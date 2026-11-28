//! The live view and the `--once` output. Both render one view model, built
//! by [`model::build`].

mod details;
pub mod json;
pub mod live;
pub mod model;
pub mod text;

use std::cell::RefCell;
use std::io::{IsTerminal, Write};

use anyhow::bail;

use crate::cli::Format;
use crate::model::{BudgetPoints, Pid, Snapshot};
use crate::observe::{self, Observer, Proc, Processes, SAMPLE_WINDOW};
use crate::queue::{self, Line, Reading};
use model::{Inputs, Sort, StackCpu, View, build};
use text::{Screen, Tone, screen};

/// The width of `--once` when stdout is not a terminal.
pub const PIPED_WIDTH: usize = 100;

/// Shows the live view until the person quits.
pub fn live() -> anyhow::Result<()> {
    if !std::io::stdout().is_terminal() {
        bail!("the live view needs a terminal; `hogtop --once` prints one sample");
    }
    let mut observer = Observer::new()?;
    std::thread::sleep(SAMPLE_WINDOW.max(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL));
    let mut sampler = Sampler::new(observer.observe())?;
    sampler.observer = Some(observer);
    let mut app = live::App::new(sampler, color_allowed());
    live::catch_termination();
    let mut terminal = match ratatui::try_init() {
        Ok(terminal) => terminal,
        Err(error) => {
            ratatui::restore();
            return Err(error.into());
        }
    };
    let outcome = live::run(&mut terminal, &mut app, &mut live::TerminalEvents);
    ratatui::restore();
    if let Some(signal) = outcome? {
        live::end_by(signal);
    }
    Ok(())
}

/// Prints one sample.
pub fn once(format: Format) -> anyhow::Result<()> {
    let view = Sampler::new(observe::sample()?)?.view(Sort::Cpu);
    let mut stdout = std::io::stdout().lock();
    match format {
        Format::Json => writeln!(stdout, "{}", json::document(&view))?,
        Format::Text => {
            let terminal = std::io::stdout().is_terminal();
            let width = if terminal {
                crossterm::terminal::size().map_or(PIPED_WIDTH, |(columns, _)| usize::from(columns))
            } else {
                PIPED_WIDTH
            };
            write!(
                stdout,
                "{}",
                plain(&screen(&view, width), terminal && color_allowed())
            )?;
        }
    }
    Ok(())
}

/// The screen as text, with ANSI colours on the notes when `color` is set.
pub fn plain(screen: &Screen, color: bool) -> String {
    let mut out = String::new();
    for line in &screen.lines {
        for span in &line.spans {
            match (color, span.tone) {
                (true, Tone::Warn) => out += &format!("\x1b[33m{}\x1b[0m", span.text),
                (true, Tone::Alarm) => out += &format!("\x1b[31m{}\x1b[0m", span.text),
                _ => out += &span.text,
            }
        }
        out.truncate(out.trim_end_matches(' ').len());
        out.push('\n');
    }
    out
}

/// <https://no-color.org>: a set, non-empty `NO_COLOR` turns colour off.
fn color_allowed() -> bool {
    std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
}

/// The machine as the view samples it: the processes and containers, the
/// queue's line, the load, and the average CPU of each stack so far.
struct Sampler {
    /// Set in the live view, which samples again on each tick.
    observer: Option<Observer>,
    snapshot: Snapshot,
    queue: Result<Reading, String>,
    load_1m: f64,
    budget: BudgetPoints,
    stack_cpu: StackCpu,
    processes: RefCell<Processes>,
}

impl Sampler {
    fn new(snapshot: Snapshot) -> anyhow::Result<Self> {
        let cores = snapshot.machine.cores.performance + snapshot.machine.cores.efficiency;
        let mut sampler = Self {
            observer: None,
            queue: Ok(Reading::Line(Line::default())),
            load_1m: 0.0,
            budget: BudgetPoints::from_env(u64::from(cores))?,
            stack_cpu: StackCpu::default(),
            processes: RefCell::new(Processes::new()),
            snapshot,
        };
        sampler.read_beside();
        Ok(sampler)
    }

    fn read_beside(&mut self) {
        self.queue = queue::read_line(self.snapshot.at).map_err(|error| format!("{error:#}"));
        self.load_1m = sysinfo::System::load_average().map_or(0.0, |load| load.one);
        self.stack_cpu.record(&self.snapshot);
    }

    fn view(&self, sort: Sort) -> View {
        build(&Inputs {
            snapshot: &self.snapshot,
            queue: &self.queue,
            load_1m: self.load_1m,
            budget: self.budget.0,
            sort,
            stack_cpu: &self.stack_cpu,
        })
    }
}

impl live::Source for Sampler {
    fn sample(&mut self) -> anyhow::Result<()> {
        if let Some(observer) = &mut self.observer {
            self.snapshot = observer.observe();
            self.read_beside();
        }
        Ok(())
    }

    fn view(&self, sort: Sort) -> View {
        Sampler::view(self, sort)
    }

    fn processes(&self, pids: &[Pid]) -> Vec<Proc> {
        self.processes.borrow_mut().of(pids)
    }
}
