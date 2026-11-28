//! The screen as lines of text, laid out for a width. `--once` prints these
//! lines, and the live screen draws the same lines with ratatui.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::model::{AgentKind, Bytes, ComposeProject, Pid, Ticket, UnixMillis, Usage, Worktree};

use super::model::{Docker, Group, Note, QueueState, QueueSummary, Totals, View, Who, Work, age};

/// Below this width the AGE column goes.
pub const AGE_FROM_WIDTH: usize = 80;
/// Below this width the MEM column goes too.
pub const MEM_FROM_WIDTH: usize = 70;

const CPU_WIDTH: usize = 5;
const MEM_WIDTH: usize = 5;
const AGE_WIDTH: usize = 4;
const NOTE_WIDTH: usize = 14;
const MIN_NAME_WIDTH: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    /// Yellow: an idle stack, many workers.
    Warn,
    /// Red: work that skipped the queue.
    Alarm,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub tone: Tone,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenLine {
    pub spans: Vec<Span>,
    /// The index in [`Screen::rows`] of the row this line belongs to.
    pub row: Option<usize>,
}

impl ScreenLine {
    pub fn text(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }
}

/// A row the person can select, named so the selection survives a refresh.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RowKey {
    /// An agent session, or `you` for `None`.
    Group(Option<Pid>),
    Work {
        group: Option<Pid>,
        label: String,
        since: UnixMillis,
    },
    Other(Pid),
    Stack(ComposeProject),
    Quiet,
    Unowned,
    Queue(Ticket),
}

pub struct Screen {
    pub lines: Vec<ScreenLine>,
    pub rows: Vec<RowKey>,
}

pub fn screen(view: &View, width: usize) -> Screen {
    let mut out = Out {
        width,
        lines: Vec::new(),
        rows: Vec::new(),
    };
    out.plain(header_line(view));
    out.plain(engine_line(view, width));
    out.plain(String::new());
    table(view, &mut out);
    if !view.queue.is_empty() {
        out.plain(String::new());
        queue(view, &mut out);
    }
    Screen {
        lines: out.lines,
        rows: out.rows,
    }
}

struct Out {
    width: usize,
    lines: Vec<ScreenLine>,
    rows: Vec<RowKey>,
}

impl Out {
    fn plain(&mut self, text: String) {
        self.lines.push(ScreenLine {
            spans: vec![Span {
                text: fit(&text, self.width),
                tone: Tone::Plain,
            }],
            row: None,
        });
    }

    fn row(&mut self, key: RowKey, lines: Vec<Vec<Span>>) {
        let index = self.rows.len();
        self.rows.push(key);
        for spans in lines {
            self.lines.push(ScreenLine {
                spans: fit_spans(spans, self.width),
                row: Some(index),
            });
        }
    }
}

fn header_line(view: &View) -> String {
    let header = &view.header;
    let load = if header.load_1m < 10.0 {
        format!("{:.1}", header.load_1m)
    } else {
        format!("{:.0}", header.load_1m)
    };
    format!(
        "hogtop · {} cores · load {load} · CPU {:.0}% · mem {} · swap {}",
        header.cores,
        header.cpu_percent,
        usage(header.memory),
        usage(header.swap),
    )
}

fn engine_line(view: &View, width: usize) -> String {
    let queue = match &view.header.queue {
        QueueSummary::Read {
            used,
            budget,
            waiting,
        } => format!("queue: {used}/{budget} points, {waiting} waiting"),
        QueueSummary::Busy => "queue: busy".into(),
        QueueSummary::NotRead { reason } => format!("queue: not read ({})", visible(reason)),
    };
    let docker = match &view.header.docker {
        Docker::Reached {
            engine, containers, ..
        } => format!(
            "docker: {engine}, {containers} container{}",
            plural(*containers)
        ),
        Docker::NotReached { reason } => format!("docker: not reached ({})", visible(reason)),
    };
    let separator = " · ";
    let room = width.saturating_sub(queue.width() + separator.width());
    format!(
        "{}{separator}{queue}",
        fit(&docker, room.max(MIN_NAME_WIDTH))
    )
}

struct Columns {
    name: usize,
    mem: bool,
    age: bool,
}

impl Columns {
    fn for_width(width: usize) -> Self {
        let age = width >= AGE_FROM_WIDTH;
        let mem = width >= MEM_FROM_WIDTH;
        let fixed = 1
            + CPU_WIDTH
            + usize::from(mem) * (1 + MEM_WIDTH)
            + usize::from(age) * (1 + AGE_WIDTH)
            + 2
            + NOTE_WIDTH;
        Self {
            name: width.saturating_sub(fixed).max(MIN_NAME_WIDTH),
            mem,
            age,
        }
    }

    /// The name, CPU, MEM and AGE cells, then each note on its own line.
    fn cells(
        &self,
        name: &str,
        totals: Option<Totals>,
        age_ms: Option<u64>,
        notes: &[Note],
    ) -> Vec<Vec<Span>> {
        let mut before = pad(name, self.name);
        let cell = |text: String, width: usize| format!(" {text:>width$}");
        before += &cell(
            totals.map_or(String::new(), |totals| {
                format!("{:.0}%", totals.cpu_percent)
            }),
            CPU_WIDTH,
        );
        if self.mem {
            before += &cell(
                totals.map_or(String::new(), |totals| bytes(totals.resident)),
                MEM_WIDTH,
            );
        }
        if self.age {
            before += &cell(age_ms.map(age).unwrap_or_default(), AGE_WIDTH);
        }
        before += "  ";
        let indent = " ".repeat(before.width());
        let mut lines = vec![vec![plain(before)]];
        for (index, note) in notes.iter().enumerate() {
            let span = Span {
                text: note.text(),
                tone: tone(*note),
            };
            if index == 0 {
                lines[0].push(span);
            } else {
                lines.push(vec![plain(indent.clone()), span]);
            }
        }
        lines
    }

    fn heading(&self) -> String {
        let mut text = pad("SESSION / WORK", self.name);
        text += &format!(" {:>CPU_WIDTH$}", "CPU");
        if self.mem {
            text += &format!(" {:>MEM_WIDTH$}", "MEM");
        }
        if self.age {
            text += &format!(" {:>AGE_WIDTH$}", "AGE");
        }
        text + "  NOTE"
    }
}

fn table(view: &View, out: &mut Out) {
    let columns = Columns::for_width(out.width);
    out.plain(columns.heading());
    for group in &view.groups {
        group_rows(view, group, &columns, out);
    }
    if !view.stacks.is_empty() {
        out.plain("compose stacks".into());
        for stack in &view.stacks {
            let name = match &stack.worktree {
                Some(worktree) => format!(
                    "  {} · {}",
                    visible(&stack.project.0),
                    worktree_label(view, Some(worktree))
                ),
                None => format!("  {}", visible(&stack.project.0)),
            };
            let lines = columns.cells(&name, Some(stack.totals), Some(stack.age_ms), &stack.notes);
            out.row(RowKey::Stack(stack.project.clone()), lines);
        }
    }
    if let Some(quiet) = &view.quiet {
        let name = format!(
            "+{} quiet session{}",
            quiet.sessions,
            plural(quiet.sessions)
        );
        out.row(
            RowKey::Quiet,
            columns.cells(&name, Some(quiet.totals), None, &[]),
        );
    }
    let name = format!(
        "unowned ({} process{})",
        view.unowned.processes,
        if view.unowned.processes == 1 {
            ""
        } else {
            "es"
        }
    );
    out.row(
        RowKey::Unowned,
        columns.cells(&name, Some(view.unowned), None, &[]),
    );
}

fn group_rows(view: &View, group: &Group, columns: &Columns, out: &mut Out) {
    let pid = match &group.who {
        Who::Agent(session) => Some(session.pid),
        Who::You => None,
    };
    let name = match &group.who {
        Who::Agent(session) => format!(
            "{} {}  {}",
            kind_name(session.kind),
            session.pid.0,
            worktree_label(view, group.worktree.as_ref())
        ),
        Who::You => "you".into(),
    };
    out.row(
        RowKey::Group(pid),
        columns.cells(&name, Some(group.totals), None, &[]),
    );
    for work in &group.workloads {
        out.row(
            RowKey::Work {
                group: pid,
                label: work.label.clone(),
                since: work.since,
            },
            columns.cells(
                &work_name(view, group, work),
                Some(work.totals),
                Some(work.age_ms),
                &work.notes,
            ),
        );
    }
    if let (Some(other), Some(pid)) = (&group.other, pid)
        && !group.workloads.is_empty()
    {
        let name = format!("  other processes ({})", other.totals.processes);
        out.row(
            RowKey::Other(pid),
            columns.cells(&name, Some(other.totals), None, &[]),
        );
    }
}

fn work_name(view: &View, group: &Group, work: &Work) -> String {
    let name = format!("  {} ({})", visible(&work.label), work.totals.processes);
    match &work.worktree {
        Some(worktree) if group.worktree.as_ref() != Some(worktree) => {
            format!("{name} · {}", worktree_label(view, Some(worktree)))
        }
        _ => name,
    }
}

fn worktree_label(view: &View, worktree: Option<&Worktree>) -> String {
    visible(view.worktree_name(worktree))
}

const STATE_WIDTH: usize = 8;
const CLASS_WIDTH: usize = 8;
const POINTS_WIDTH: usize = 3;
const WAIT_WIDTH: usize = 8;

fn queue(view: &View, out: &mut Out) {
    let fixed = STATE_WIDTH + 1 + CLASS_WIDTH + 1 + 1 + POINTS_WIDTH + 1 + WAIT_WIDTH + 1;
    let flexible = out.width.saturating_sub(fixed).max(2 * MIN_NAME_WIDTH);
    let worktree_width = flexible * 2 / 5;
    let command_width = flexible - worktree_width;
    let line =
        |state: &str, class: &str, worktree: &str, command: &str, points: &str, wait: &str| {
            format!(
                "{} {} {} {} {points:>POINTS_WIDTH$} {wait:>WAIT_WIDTH$}",
                pad(state, STATE_WIDTH),
                pad(class, CLASS_WIDTH),
                pad(worktree, worktree_width),
                pad(command, command_width),
            )
        };
    out.plain(line("QUEUE", "", "WORKTREE", "COMMAND", "PTS", "WAIT"));
    for row in &view.queue {
        let (state, wait) = match row.state {
            QueueState::Running => ("running", age(row.elapsed_ms)),
            QueueState::Next => ("next", age(row.elapsed_ms)),
            QueueState::Waiting => ("waiting", age(row.elapsed_ms)),
            QueueState::Kept { until } => (
                "kept",
                format!("{} left", age(until.0.saturating_sub(view.at.0))),
            ),
        };
        let text = line(
            state,
            row.agent.map_or("you", kind_name),
            &worktree_label(view, row.worktree.as_ref()),
            &visible(&row.command),
            &row.points.to_string(),
            &wait,
        );
        out.row(RowKey::Queue(row.ticket), vec![vec![plain(text)]]);
    }
}

pub fn kind_name(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => "claude",
        AgentKind::Codex => "codex",
        AgentKind::Opencode => "opencode",
        AgentKind::Gemini => "gemini",
        AgentKind::CursorAgent => "cursor-agent",
    }
}

fn tone(note: Note) -> Tone {
    match note {
        Note::SkippedQueue => Tone::Alarm,
        Note::Idle { .. } | Note::Workers(_) => Tone::Warn,
        Note::Queued => Tone::Plain,
    }
}

fn plain(text: String) -> Span {
    Span {
        text,
        tone: Tone::Plain,
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const MIB: f64 = 1024.0 * 1024.0;

/// `110M`, `2.3G`, `24G`.
pub fn bytes(bytes: Bytes) -> String {
    let value = bytes.0 as f64;
    if value < GIB {
        format!("{:.0}M", value / MIB)
    } else if value < 10.0 * GIB {
        format!("{:.1}G", value / GIB)
    } else {
        format!("{:.0}G", value / GIB)
    }
}

/// `21.8/24G`.
fn usage(usage: Usage) -> String {
    let total = usage.total.0 as f64 / GIB;
    let total = if total < 10.0 {
        format!("{total:.1}")
    } else {
        format!("{total:.0}")
    };
    format!("{:.1}/{total}G", usage.used.0 as f64 / GIB)
}

const CONTROL: char = '�';

/// The text with every control character replaced, so a name, an argument or
/// a path cannot move the cursor or break a column.
pub fn visible(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_control() {
                CONTROL
            } else {
                character
            }
        })
        .collect()
}

/// Cuts the text to the width, ending in `…` when it was cut.
pub fn fit(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for character in text.chars() {
        let char_width = character.width().unwrap_or(0);
        if used + char_width + 1 > width {
            break;
        }
        out.push(character);
        used += char_width;
    }
    if width > 0 {
        out.push('…');
    }
    out
}

fn pad(text: &str, width: usize) -> String {
    let text = fit(text, width);
    let fill = width.saturating_sub(text.width());
    text + &" ".repeat(fill)
}

fn fit_spans(spans: Vec<Span>, width: usize) -> Vec<Span> {
    let mut room = width;
    let mut out = Vec::new();
    for span in spans {
        if room == 0 {
            break;
        }
        let text = fit(&span.text, room);
        room = room.saturating_sub(text.width());
        out.push(Span {
            text,
            tone: span.tone,
        });
    }
    out
}
