//! The live screen: its state, its keys, its drawing and its event loop.

use std::io;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::Backend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span as Styled};
use ratatui::widgets::{Block, Paragraph};

use crate::model::Pid;
use crate::observe::Proc;

use super::details::details;
use super::model::{Sort, View};
use super::text::{RowKey, Tone, fit, screen};

/// How often the live screen samples the machine.
pub const TICK: Duration = Duration::from_secs(1);

/// Where the live screen gets its samples.
pub trait Source {
    /// Takes a new sample.
    fn sample(&mut self) -> anyhow::Result<()>;
    /// The last sample, sorted.
    fn view(&self, sort: Sort) -> View;
    /// The given processes as of now, for the details pane.
    fn processes(&self, pids: &[Pid]) -> Vec<Proc>;
}

/// Where the live screen gets its keys.
pub trait Events {
    /// The next event, or `None` when `timeout` passes first.
    fn next(&mut self, timeout: Duration) -> io::Result<Option<Event>>;
    /// The termination signal that arrived, if one did.
    fn termination(&mut self) -> Option<Signal> {
        None
    }
}

/// A termination signal the view caught so it could restore the terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signal(pub libc::c_int);

static TERMINATION: AtomicI32 = AtomicI32::new(0);

/// Catches SIGTERM and SIGHUP, which would otherwise end the view with the
/// terminal still in raw mode and the alternate screen.
pub fn catch_termination() {
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only stores an atomic, and `action` is a plain C
        // struct that sigaction reads.
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = on_termination as *const () as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART;
        unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) };
    }
}

extern "C" fn on_termination(signal: libc::c_int) {
    TERMINATION.store(signal, Ordering::SeqCst);
}

/// Ends the process with the signal it caught, after the terminal is restored,
/// so a shell reads the signal rather than an exit code.
pub fn end_by(signal: Signal) -> ! {
    // SAFETY: setting the default action and raising the signal are plain calls.
    unsafe {
        libc::signal(signal.0, libc::SIG_DFL);
        libc::raise(signal.0);
    }
    std::process::exit(128 + signal.0)
}

pub struct TerminalEvents;

impl Events for TerminalEvents {
    fn next(&mut self, timeout: Duration) -> io::Result<Option<Event>> {
        if crossterm::event::poll(timeout)? {
            crossterm::event::read().map(Some)
        } else {
            Ok(None)
        }
    }

    fn termination(&mut self) -> Option<Signal> {
        let signal = TERMINATION.swap(0, Ordering::SeqCst);
        (signal != 0).then_some(Signal(signal))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    None,
    Details,
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Quit,
}

pub struct App<S> {
    source: S,
    color: bool,
    sort: Sort,
    view: View,
    selected: Option<RowKey>,
    pane: Pane,
    details: Vec<String>,
}

impl<S: Source> App<S> {
    pub fn new(source: S, color: bool) -> Self {
        let view = source.view(Sort::Cpu);
        Self {
            source,
            color,
            sort: Sort::Cpu,
            view,
            selected: None,
            pane: Pane::None,
            details: Vec::new(),
        }
    }

    pub fn sort(&self) -> Sort {
        self.sort
    }

    pub fn pane(&self) -> Pane {
        self.pane
    }

    pub fn selected(&self) -> Option<&RowKey> {
        self.selected.as_ref()
    }

    pub fn tick(&mut self) -> anyhow::Result<()> {
        self.source.sample()?;
        self.rebuild();
        Ok(())
    }

    fn rebuild(&mut self) {
        self.view = self.source.view(self.sort);
        if self.pane == Pane::Details {
            self.details = match &self.selected {
                Some(key) => details(&self.view, key, &|pids| self.source.processes(pids)),
                None => Vec::new(),
            };
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Flow {
        match key.code {
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Flow::Quit;
            }
            KeyCode::Char('q') => return Flow::Quit,
            KeyCode::Esc if self.pane == Pane::None => return Flow::Quit,
            KeyCode::Esc => self.pane = Pane::None,
            KeyCode::Down | KeyCode::Char('j') => self.step(1),
            KeyCode::Up | KeyCode::Char('k') => self.step(-1),
            KeyCode::Enter if self.selected.is_some() => {
                self.pane = match self.pane {
                    Pane::Details => Pane::None,
                    Pane::None | Pane::Help => Pane::Details,
                };
                self.rebuild();
            }
            KeyCode::Char('s') => {
                self.sort = self.sort.toggled();
                self.rebuild();
            }
            KeyCode::Char('?') => {
                self.pane = match self.pane {
                    Pane::Help => Pane::None,
                    Pane::None | Pane::Details => Pane::Help,
                };
            }
            _ => {}
        }
        Flow::Continue
    }

    fn step(&mut self, by: isize) {
        let rows = screen(&self.view, 100).rows;
        if rows.is_empty() {
            return;
        }
        let at = self
            .selected
            .as_ref()
            .and_then(|key| rows.iter().position(|row| row == key));
        let next = match at {
            Some(at) => at.saturating_add_signed(by).min(rows.len() - 1),
            None if by > 0 => 0,
            None => rows.len() - 1,
        };
        self.selected = Some(rows[next].clone());
        if self.pane == Pane::Details {
            self.rebuild();
        }
    }

    pub fn draw(&self, frame: &mut Frame) {
        let area = frame.area();
        let width = usize::from(area.width);
        let pane_lines: Vec<String> = match self.pane {
            Pane::None => Vec::new(),
            Pane::Details => self.details.clone(),
            Pane::Help => HELP.lines().map(str::to_owned).collect(),
        };
        let pane_height = match self.pane {
            Pane::None => 0,
            _ => (pane_lines.len() as u16 + 2).min(area.height / 2),
        };
        let [table_area, pane_area, keys_area] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(pane_height),
            Constraint::Length(1),
        ])
        .areas(area);

        let shown = screen(&self.view, width);
        let selected = self
            .selected
            .as_ref()
            .and_then(|key| shown.rows.iter().position(|row| row == key));
        let lines: Vec<Line> = shown
            .lines
            .iter()
            .map(|line| {
                let spans: Vec<Styled> = line
                    .spans
                    .iter()
                    .map(|span| Styled::styled(span.text.clone(), self.tone(span.tone)))
                    .collect();
                let styled = Line::from(spans);
                if line.row.is_some() && line.row == selected {
                    styled.style(Style::new().add_modifier(Modifier::REVERSED))
                } else {
                    styled
                }
            })
            .collect();
        let last_selected_line = selected.and_then(|selected| {
            shown
                .lines
                .iter()
                .rposition(|line| line.row == Some(selected))
        });
        let height = usize::from(table_area.height);
        let scroll = match last_selected_line {
            Some(last) if last >= height => last + 1 - height,
            _ => 0,
        };
        frame.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), table_area);

        if self.pane != Pane::None {
            let title = match self.pane {
                Pane::Help => " help ",
                _ => " details ",
            };
            let inner = usize::from(pane_area.width.saturating_sub(2));
            let text: Vec<Line> = pane_lines
                .iter()
                .map(|line| Line::from(fit(line, inner)))
                .collect();
            frame.render_widget(
                Paragraph::new(text).block(Block::bordered().title(title)),
                pane_area,
            );
        }

        let sort = match self.sort {
            Sort::Cpu => "cpu",
            Sort::Memory => "mem",
        };
        let keys = format!("q quit  ctrl-c quit  ↑↓ select  enter details  s sort: {sort}  ? help");
        frame.render_widget(Paragraph::new(fit(&keys, width)), keys_area);
    }

    fn tone(&self, tone: Tone) -> Style {
        match (self.color, tone) {
            (true, Tone::Warn) => Style::new().fg(Color::Yellow),
            (true, Tone::Alarm) => Style::new().fg(Color::Red),
            _ => Style::new(),
        }
    }
}

const HELP: &str = "\
q, Esc    quit (Esc first closes this pane)
ctrl-c    quit from any pane
↑ ↓ j k   select a row
Enter     details of the selected row
s         sort by CPU or by memory
?         this help
Nothing in this view changes the machine.";

/// Draws, reads keys, and samples once per [`TICK`] until the person quits or
/// a termination signal arrives.
pub fn run<B: Backend, S: Source>(
    terminal: &mut Terminal<B>,
    app: &mut App<S>,
    events: &mut impl Events,
) -> anyhow::Result<Option<Signal>>
where
    B::Error: Send + Sync + 'static,
{
    let mut next_tick = Instant::now() + TICK;
    loop {
        if let Some(signal) = events.termination() {
            return Ok(Some(signal));
        }
        terminal.draw(|frame| app.draw(frame))?;
        let timeout = next_tick.saturating_duration_since(Instant::now());
        match events.next(timeout)? {
            Some(Event::Key(key)) if key.kind == KeyEventKind::Press => {
                if app.on_key(key) == Flow::Quit {
                    return Ok(None);
                }
            }
            Some(Event::Resize(columns, rows)) => {
                terminal.resize(Rect::new(0, 0, columns, rows))?;
            }
            Some(_) => {}
            None => {
                app.tick()?;
                next_tick = Instant::now() + TICK;
            }
        }
    }
}
