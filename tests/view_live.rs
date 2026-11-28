mod view_support;

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use hogtop::model::{Bytes, Pid, UnixMillis};
use hogtop::observe::Proc;
use hogtop::view::live::{App, Events, Pane, Source, run};
use hogtop::view::model::{Sort, View};
use hogtop::view::text::RowKey;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::{Terminal, TerminalOptions, Viewport};
use unicode_width::UnicodeWidthStr;
use view_support::*;

struct Fixture {
    processes: HashMap<Pid, Proc>,
    samples: Rc<Cell<u32>>,
}

fn proc(pid: u32, parent: u32, argv: &str) -> Proc {
    Proc {
        pid: Pid(pid),
        parent: Some(Pid(parent)),
        name: argv.split(' ').next().unwrap().to_owned(),
        argv: argv.split(' ').map(str::to_owned).collect(),
        cwd: Some(PathBuf::from(APP_A)),
        started_at: UnixMillis(NOW.0 - 240_000 + u64::from(pid)),
        cpu_percent: 0.0,
        resident: Bytes(0),
    }
}

impl Fixture {
    /// claude 100 → zsh 101 → pnpm 102 → vitest 110, whose nine workers
    /// are 111 to 119.
    fn new() -> (Self, Rc<Cell<u32>>) {
        let mut processes = vec![
            proc(100, 1, "claude"),
            proc(101, 100, "zsh -c pnpm test"),
            proc(102, 101, "pnpm test"),
            proc(110, 102, "vitest run"),
        ];
        processes.extend((111..120).map(|pid| proc(pid, 110, "node worker.js")));
        let samples = Rc::new(Cell::new(0));
        let fixture = Fixture {
            processes: processes
                .into_iter()
                .map(|process| (process.pid, process))
                .collect(),
            samples: samples.clone(),
        };
        (fixture, samples)
    }
}

impl Source for Fixture {
    fn sample(&mut self) -> anyhow::Result<()> {
        self.samples.set(self.samples.get() + 1);
        Ok(())
    }

    fn view(&self, sort: Sort) -> View {
        view(sort)
    }

    fn processes(&self, pids: &[Pid]) -> Vec<Proc> {
        pids.iter()
            .filter_map(|pid| self.processes.get(pid).cloned())
            .collect()
    }
}

/// Scripted input: `Some` is an event, `None` lets a tick pass. Running out
/// is an error, so a key that fails to quit ends the test instead of hanging.
struct Script(VecDeque<Option<Event>>);

impl Events for Script {
    fn next(&mut self, _timeout: Duration) -> io::Result<Option<Event>> {
        self.0
            .pop_front()
            .ok_or_else(|| io::Error::other("the script ran out of keys"))
    }
}

fn key(code: KeyCode) -> Option<Event> {
    Some(Event::Key(KeyEvent::from(code)))
}

fn char_key(character: char) -> Option<Event> {
    key(KeyCode::Char(character))
}

fn ctrl_c() -> Option<Event> {
    Some(Event::Key(KeyEvent::new(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    )))
}

fn play(script: Vec<Option<Event>>) -> (App<Fixture>, Terminal<TestBackend>, u32) {
    let (fixture, samples) = Fixture::new();
    let mut app = App::new(fixture, true);
    // A fixed viewport lets a scripted resize reach the layout, as the
    // terminal's own size does in the live view.
    let mut terminal = Terminal::with_options(
        TestBackend::new(100, 40),
        TerminalOptions {
            viewport: Viewport::Fixed(Rect::new(0, 0, 100, 40)),
        },
    )
    .unwrap();
    let ended = run(&mut terminal, &mut app, &mut Script(script.into()))
        .expect("the loop ends on a quit key");
    assert!(ended.is_none(), "a signal ended the loop");
    terminal.draw(|frame| app.draw(frame)).unwrap();
    (app, terminal, samples.get())
}

fn screen_lines(terminal: &Terminal<TestBackend>) -> Vec<String> {
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

fn reversed(terminal: &Terminal<TestBackend>, y: u16) -> bool {
    terminal.backend().buffer()[(0, y)]
        .modifier
        .contains(Modifier::REVERSED)
}

#[test]
fn q_quits_and_esc_quits() {
    play(vec![char_key('q')]);
    play(vec![key(KeyCode::Esc)]);
}

#[test]
fn ctrl_c_quits_from_any_pane() {
    play(vec![ctrl_c()]);
    play(vec![char_key('?'), ctrl_c()]);
    play(vec![char_key('j'), key(KeyCode::Enter), ctrl_c()]);
}

#[test]
fn esc_first_closes_an_open_pane() {
    let (app, _, samples) = play(vec![char_key('?'), key(KeyCode::Esc), None, char_key('q')]);
    assert_eq!(app.pane(), Pane::None);
    assert_eq!(samples, 1, "the loop ended on the first Esc");
}

#[test]
fn arrows_and_j_k_move_the_selection_and_the_selected_row_is_reversed() {
    let (app, terminal, _) = play(vec![
        key(KeyCode::Down),
        char_key('j'),
        char_key('j'),
        char_key('k'),
        char_key('q'),
    ]);
    assert_eq!(
        app.selected(),
        Some(&RowKey::Work {
            group: Some(Pid(100)),
            label: "vitest".into(),
            since: UnixMillis(NOW.0 - 240_000),
        })
    );
    let lines = screen_lines(&terminal);
    let vitest = lines
        .iter()
        .position(|line| line.contains("vitest (10)"))
        .unwrap();
    assert!(reversed(&terminal, vitest as u16));
    assert!(
        reversed(&terminal, vitest as u16 + 1),
        "the second note line is part of the row"
    );
    assert!(!reversed(&terminal, vitest as u16 - 1));

    let (app, ..) = play(vec![key(KeyCode::Down), key(KeyCode::Up), char_key('q')]);
    assert_eq!(app.selected(), Some(&RowKey::Group(Some(Pid(100)))));
}

#[test]
fn enter_opens_the_details_of_the_selected_workload() {
    let (app, terminal, _) = play(vec![
        char_key('j'),
        char_key('j'),
        key(KeyCode::Enter),
        char_key('q'),
    ]);
    assert_eq!(app.pane(), Pane::Details);
    let text = screen_lines(&terminal).join("\n");
    assert!(text.contains("claude → zsh → pnpm → vitest"), "{text}");
    assert!(text.contains("vitest run"), "{text}");
    assert!(text.contains(APP_A), "{text}");
    assert!(text.contains("110 111 112"), "{text}");
    assert!(text.contains("skipped"), "{text}");
}

#[test]
fn the_details_of_a_queued_workload_show_its_holder() {
    // Rows: claude 100, vitest, tsc, other, you, playwright, codex 200, cargo.
    let mut script = vec![char_key('j'); 8];
    script.extend([key(KeyCode::Enter), char_key('q')]);
    let (_, terminal, _) = play(script);
    let text = screen_lines(&terminal).join("\n");
    assert!(
        text.contains("ticket 7, 1 point, held for 12s by hogtop 900"),
        "{text}"
    );
}

#[test]
fn s_sorts_by_memory_and_back_to_cpu() {
    let (app, terminal, _) = play(vec![char_key('s'), char_key('q')]);
    assert_eq!(app.sort(), Sort::Memory);
    let lines = screen_lines(&terminal);
    let first_group = lines
        .iter()
        .find(|line| line.starts_with("claude") || line.starts_with("you"))
        .unwrap();
    assert!(first_group.starts_with("you"), "{lines:#?}");
    assert!(lines.iter().any(|line| line.contains("s sort: mem")));

    let (app, ..) = play(vec![char_key('s'), char_key('s'), char_key('q')]);
    assert_eq!(app.sort(), Sort::Cpu);
}

#[test]
fn a_tick_samples_again_and_a_resize_redraws() {
    let (_, terminal, samples) = play(vec![None, Some(Event::Resize(60, 30)), None, char_key('q')]);
    assert_eq!(samples, 2);
    let lines = screen_lines(&terminal);
    assert!(lines[0].starts_with("hogtop · 8 cores"));
    let heading = lines
        .iter()
        .find(|line| line.starts_with("SESSION / WORK"))
        .unwrap();
    assert!(
        !heading.contains("MEM"),
        "the 60-column layout kept MEM: {heading}"
    );
    assert!(!heading.contains("AGE"), "{heading}");
    assert!(lines.iter().all(|line| line.width() <= 60), "{lines:#?}");
}
