//! The wrapper: worker variables, spawn, signals, exit code.

use std::ffi::c_int;
use std::io::ErrorKind;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitCode, ExitStatus};
use std::sync::atomic::{AtomicI32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Context;
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::process::Signal;

use crate::cli::RunRequest;
use crate::model::BudgetPoints;
use crate::observe::current_owner;
use crate::queue::{Home, Place, Queue, Request, Turn};

/// Marks a process that runs inside a held slot; its value is the ticket.
const HELD: &str = "HOGTOP_HELD";
/// Set only when the caller has not set them.
const WORKER_VARIABLES: [&str; 3] = ["VITEST_MAX_WORKERS", "CARGO_BUILD_JOBS", "GOMAXPROCS"];
const FIRST_POLL: Duration = Duration::from_millis(20);
const LAST_POLL: Duration = Duration::from_millis(250);

const EXIT_MAX_WAIT: u8 = 75;
const EXIT_HOGTOP_FAILED: u8 = 125;
const EXIT_CANNOT_RUN: u8 = 126;
const EXIT_NOT_FOUND: u8 = 127;

/// Waits for room, runs the command, and returns its exit code.
pub fn run(request: RunRequest) -> anyhow::Result<ExitCode> {
    Ok(wrap(request).unwrap_or_else(|error| {
        eprintln!("hogtop: {error:#}");
        ExitCode::from(EXIT_HOGTOP_FAILED)
    }))
}

fn wrap(request: RunRequest) -> anyhow::Result<ExitCode> {
    let mut command = Command::new(&request.command[0]);
    command.args(&request.command[1..]);
    let program = request.command[0].to_string_lossy().into_owned();

    if std::env::var_os(HELD).is_some() {
        let error = command.exec();
        return Ok(not_started(&program, &error));
    }

    let cores = thread::available_parallelism()
        .context("cannot count the cores")?
        .get() as u64;
    let budget = budget(cores)?;
    let points = BudgetPoints(request.cost.0.min(budget.0));
    let queue = Queue::new(Home::locate()?, budget);
    let queued = Request {
        points,
        owner: current_owner(),
        cwd: std::env::current_dir().context("cannot read the current folder")?,
        command: request
            .command
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect(),
    };
    let Some(place) = wait(&queue, &queued, request.max_wait)? else {
        return Ok(ExitCode::from(EXIT_MAX_WAIT));
    };

    let cpus = (cores * u64::from(points.0) / u64::from(budget.0)).max(1);
    command
        .env(HELD, place.ticket.0.to_string())
        .env("HOGTOP_CPUS", cpus.to_string());
    for name in WORKER_VARIABLES {
        if std::env::var_os(name).is_none() {
            command.env(name, cpus.to_string());
        }
    }
    // Every process of the command inherits the lock, so the slot stays held
    // until the last of them exits, even when this wrapper is killed.
    fcntl_setfd(&place.lock, FdFlags::empty()).context("cannot pass the lock on")?;

    let code = match command.spawn() {
        Ok(child) => exit_code(wait_forwarding_signals(child)?),
        Err(error) => not_started(&program, &error),
    };
    drop(place);
    if let Err(error) = queue.release() {
        eprintln!("hogtop: {error:#}");
    }
    Ok(code)
}

/// `HOGTOP_BUDGET`, else a quarter of the cores and at least 1.
fn budget(cores: u64) -> anyhow::Result<BudgetPoints> {
    match std::env::var("HOGTOP_BUDGET") {
        Ok(value) => match value.parse::<u32>() {
            Ok(points) if points > 0 => Ok(BudgetPoints(points)),
            _ => anyhow::bail!("HOGTOP_BUDGET must be a whole number above 0, not {value:?}"),
        },
        Err(_) => Ok(BudgetPoints((cores / 4).max(1) as u32)),
    }
}

/// `None` when `max_wait` ran out first; the queue then keeps the place.
fn wait(
    queue: &Queue,
    request: &Request,
    max_wait: Option<Duration>,
) -> anyhow::Result<Option<Place>> {
    let deadline = max_wait.map(|wait| Instant::now() + wait);
    let (place, mut turn) = queue.join(request)?;
    let mut pause = FIRST_POLL;
    while turn == Turn::Waiting {
        let mut sleep = pause;
        if let Some(deadline) = deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(match queue.give_up(&place)? {
                    Turn::Admitted => Some(place),
                    Turn::Waiting => None,
                });
            }
            sleep = sleep.min(left);
        }
        thread::sleep(sleep);
        pause = (pause * 2).min(LAST_POLL);
        turn = queue.poll(&place)?;
    }
    Ok(Some(place))
}

static CHILD: AtomicI32 = AtomicI32::new(0);

unsafe extern "C" {
    fn signal(signum: c_int, handler: extern "C" fn(c_int)) -> usize;
}

extern "C" fn forward(signal: c_int) {
    if let Some(child) = rustix::process::Pid::from_raw(CHILD.load(Ordering::Relaxed)) {
        // SAFETY: the kernel only delivers valid signal numbers.
        let _ = rustix::process::kill_process(child, unsafe { Signal::from_raw_unchecked(signal) });
    }
}

fn wait_forwarding_signals(mut child: Child) -> anyhow::Result<ExitStatus> {
    CHILD.store(child.id() as i32, Ordering::Relaxed);
    for forwarded in [Signal::INT, Signal::TERM, Signal::HUP] {
        // SAFETY: `forward` only reads an atomic and calls kill, both async-signal-safe.
        unsafe { signal(forwarded.as_raw(), forward) };
    }
    child.wait().context("cannot wait for the command")
}

fn exit_code(status: ExitStatus) -> ExitCode {
    match (status.code(), status.signal()) {
        (Some(code), _) => ExitCode::from(code as u8),
        (None, Some(signal)) => ExitCode::from(128 + signal as u8),
        (None, None) => ExitCode::from(EXIT_HOGTOP_FAILED),
    }
}

/// The codes of `env` and `timeout`: 127 when the program is not found, 126
/// when it cannot run.
fn not_started(program: &str, error: &std::io::Error) -> ExitCode {
    eprintln!("hogtop: {program}: {error}");
    match error.kind() {
        ErrorKind::NotFound => ExitCode::from(EXIT_NOT_FOUND),
        _ => ExitCode::from(EXIT_CANNOT_RUN),
    }
}
