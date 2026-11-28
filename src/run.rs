//! The wrapper: worker variables, spawn, signals, exit code.

use std::ffi::{c_int, c_void};
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitCode, ExitStatus};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};
use std::{mem, ptr, thread};

use anyhow::Context;
use rustix::io::{FdFlags, fcntl_setfd};

use crate::cli::RunRequest;
use crate::model::BudgetPoints;
use crate::model::UnixMillis;
use crate::observe::current_owner;
use crate::queue::{Home, Queue, Request, Turn, Waited};

/// Marks a process that runs inside a held slot. Its value is
/// `<ticket>:<fd>`, the descriptor of the slot's locked record file.
const HELD: &str = "HOGTOP_HELD";
/// Set only when the caller has not set them.
const WORKER_VARIABLES: [&str; 3] = ["VITEST_MAX_WORKERS", "CARGO_BUILD_JOBS", "GOMAXPROCS"];
/// How often a waiter at the head of the line polls; each full budget of
/// points ahead of it doubles the pause, up to `LAST_POLL`.
const FIRST_POLL: Duration = Duration::from_millis(20);
const LAST_POLL: Duration = Duration::from_millis(250);

const EXIT_MAX_WAIT: u8 = 75;
/// Every failure of hogtop itself, usage errors included, so it never reads
/// as a failure of the command.
pub const EXIT_HOGTOP_FAILED: u8 = 125;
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

    let home = Home::locate()?;
    if let Some(held) = std::env::var_os(HELD) {
        if home.holds(&held.to_string_lossy()) {
            let error = command.exec();
            return Ok(not_started(&program, &error));
        }
        eprintln!("hogtop: {HELD}={held:?} names no slot this process holds; waiting in line");
    }

    let cores = thread::available_parallelism()
        .context("cannot count the cores")?
        .get() as u64;
    let queue = Queue::new(home, budget(cores)?);
    let queued = Request {
        points: request.cost,
        owner: current_owner(),
        cwd: std::env::current_dir().context("cannot read the current folder")?,
        command: request
            .command
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect(),
    };
    let started = Instant::now();
    let (place, share) = match wait(&queue, &queued, request.max_wait)? {
        Waited::Admitted(place, share) => (place, share),
        Waited::Kept { until } => {
            eprintln!(
                "hogtop: gave up after waiting {} s (exit {EXIT_MAX_WAIT}); the same command keeps its place in line until {}",
                started.elapsed().as_secs(),
                clock_time(until),
            );
            return Ok(ExitCode::from(EXIT_MAX_WAIT));
        }
    };

    let cpus = (cores * u64::from(share.points.0) / u64::from(share.budget.0)).max(1);
    command
        .env(
            HELD,
            format!("{}:{}", place.ticket.0, place.lock.as_raw_fd()),
        )
        .env("HOGTOP_CPUS", cpus.to_string());
    for name in WORKER_VARIABLES {
        if std::env::var_os(name).is_none() {
            command.env(name, cpus.to_string());
        }
    }
    // Every process of the command inherits the lock, so the slot stays held
    // until the last of them exits, even when this wrapper is killed.
    fcntl_setfd(&place.lock, FdFlags::empty()).context("cannot pass the lock on")?;

    let status = match spawn_forwarding_signals(&mut command) {
        Ok(child) => wait_for(child)?,
        Err(error) => return Ok(not_started(&program, &error)),
    };
    drop(place);
    Ok(match (status.code(), status.signal()) {
        (Some(code), _) => ExitCode::from(code as u8),
        (None, Some(signal)) => die_by(signal),
        (None, None) => ExitCode::from(EXIT_HOGTOP_FAILED),
    })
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

fn wait(queue: &Queue, request: &Request, max_wait: Option<Duration>) -> anyhow::Result<Waited> {
    // A wait too long for the clock to reach waits forever.
    let deadline = max_wait.and_then(|wait| Instant::now().checked_add(wait));
    let (mut place, mut turn) = queue.join(request)?;
    loop {
        let rounds = match turn {
            Turn::Admitted(share) => return Ok(Waited::Admitted(place, share)),
            Turn::Waiting { rounds } => rounds,
        };
        let mut sleep = FIRST_POLL.saturating_mul(1 << rounds.min(4)).min(LAST_POLL);
        if let Some(deadline) = deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return queue.give_up(place);
            }
            sleep = sleep.min(left);
        }
        thread::sleep(sleep);
        turn = queue.poll(&mut place)?;
    }
}

/// Signals the wrapper passes on to the command.
const FORWARDED: [c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

/// The command's pid while it runs, else 0.
static CHILD: AtomicI32 = AtomicI32::new(0);

/// Starts the command with the forwarded signals blocked, so one that arrives
/// while it starts waits for the handler instead of being lost. The handler is
/// installed only after the spawn: the command must not inherit it, and an
/// ignored signal would be inherited.
fn spawn_forwarding_signals(command: &mut Command) -> io::Result<Child> {
    let forwarded = signal_set(&FORWARDED);
    // SAFETY: both sets are initialized, and sigprocmask only reads and writes them.
    let mut previous: libc::sigset_t = unsafe { mem::zeroed() };
    unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &forwarded, &mut previous) };
    // SAFETY: sigprocmask is async-signal-safe.
    unsafe {
        command.pre_exec(move || {
            libc::pthread_sigmask(libc::SIG_SETMASK, &previous, ptr::null_mut());
            Ok(())
        })
    };
    let spawned = command.spawn();
    if let Ok(child) = &spawned {
        CHILD.store(child.id() as i32, Ordering::SeqCst);
        for signal in FORWARDED {
            // SAFETY: `forward` is async-signal-safe: it reads atomics and
            // calls kill, open, tcgetpgrp, getpgid and close.
            let mut action: libc::sigaction = unsafe { mem::zeroed() };
            action.sa_sigaction = forward as *const () as libc::sighandler_t;
            action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
            unsafe { libc::sigaction(signal, &action, ptr::null_mut()) };
        }
    }
    // SAFETY: `previous` was filled in by the call above.
    unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &previous, ptr::null_mut()) };
    spawned
}

/// Waits for the command to end, then clears its pid before reaping it. Until
/// it is reaped the pid stays the command's, so a handler that read it never
/// signals another process.
fn wait_for(mut child: Child) -> anyhow::Result<ExitStatus> {
    // SAFETY: waitid fills in `info`, which is a plain C struct.
    let mut info: libc::siginfo_t = unsafe { mem::zeroed() };
    loop {
        let flags = libc::WEXITED | libc::WNOWAIT;
        if unsafe { libc::waitid(libc::P_PID, child.id(), &mut info, flags) } == 0 {
            break;
        }
        let error = io::Error::last_os_error();
        if error.kind() != ErrorKind::Interrupted {
            return Err(error).context("cannot wait for the command");
        }
    }
    CHILD.store(0, Ordering::SeqCst);
    child.wait().context("cannot wait for the command")
}

extern "C" fn forward(signal: c_int, info: *mut libc::siginfo_t, _context: *mut c_void) {
    let child = CHILD.load(Ordering::SeqCst);
    if child <= 0 {
        return;
    }
    let errno = errno();
    // SAFETY: with SA_SIGINFO the kernel passes a valid siginfo.
    if sent_to_hogtop_alone(signal, unsafe { &*info }, child) {
        unsafe { libc::kill(child, signal) };
    }
    unsafe { *errno_location() = errno };
}

/// A signal sent with kill() to hogtop alone. A terminal sends Ctrl-C and its
/// hangup to the whole foreground process group, the command included, so
/// forwarding those too would deliver them twice. Vitest, Playwright and
/// Compose read a second Ctrl-C as "quit now" and skip their cleanup.
#[cfg(target_os = "linux")]
fn sent_to_hogtop_alone(_signal: c_int, info: &libc::siginfo_t, _child: c_int) -> bool {
    info.si_code == libc::SI_USER
}

/// macOS reports `si_code` 0 for kill() and for the terminal alike, so the
/// test is whether the terminal reached the command itself: SIGINT and SIGHUP
/// are not forwarded while the command is in the terminal's foreground
/// process group.
#[cfg(not(target_os = "linux"))]
fn sent_to_hogtop_alone(signal: c_int, _info: &libc::siginfo_t, child: c_int) -> bool {
    signal == libc::SIGTERM || !in_terminal_foreground(child)
}

#[cfg(not(target_os = "linux"))]
fn in_terminal_foreground(child: c_int) -> bool {
    let flags = libc::O_RDONLY | libc::O_NOCTTY | libc::O_NONBLOCK | libc::O_CLOEXEC;
    // SAFETY: open, tcgetpgrp, getpgid and close are async-signal-safe.
    let terminal = unsafe { libc::open(c"/dev/tty".as_ptr(), flags) };
    if terminal < 0 {
        return false;
    }
    let foreground = unsafe { libc::tcgetpgrp(terminal) };
    unsafe { libc::close(terminal) };
    foreground > 0 && foreground == unsafe { libc::getpgid(child) }
}

fn errno() -> c_int {
    // SAFETY: the location is the calling thread's errno.
    unsafe { *errno_location() }
}

#[cfg(target_os = "linux")]
fn errno_location() -> *mut c_int {
    // SAFETY: always valid for the calling thread.
    unsafe { libc::__errno_location() }
}

#[cfg(not(target_os = "linux"))]
fn errno_location() -> *mut c_int {
    // SAFETY: always valid for the calling thread.
    unsafe { libc::__error() }
}

fn signal_set(signals: &[c_int]) -> libc::sigset_t {
    // SAFETY: sigemptyset initializes the set before sigaddset reads it.
    unsafe {
        let mut set: libc::sigset_t = mem::zeroed();
        libc::sigemptyset(&mut set);
        for &signal in signals {
            libc::sigaddset(&mut set, signal);
        }
        set
    }
}

/// Ends hogtop with the signal that ended the command, as `timeout` does. A
/// shell that ran hogtop then sees the signal: a loop stops on Ctrl-C, and
/// `$?` reads 128 plus the signal number. Returns that code only for a signal
/// whose default action does not end a process.
fn die_by(signal: c_int) -> ExitCode {
    let no_core = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    let only = signal_set(&[signal]);
    // SAFETY: plain calls on initialized values. No core file: the command
    // crashed, not hogtop.
    unsafe {
        libc::setrlimit(libc::RLIMIT_CORE, &no_core);
        libc::signal(signal, libc::SIG_DFL);
        libc::pthread_sigmask(libc::SIG_UNBLOCK, &only, ptr::null_mut());
        libc::raise(signal);
    }
    ExitCode::from(128 + signal as u8)
}

/// `14:03:05` in the local time zone.
fn clock_time(at: UnixMillis) -> String {
    let seconds = (at.0 / 1000) as libc::time_t;
    // SAFETY: localtime_r only reads `seconds` and writes `local`.
    let mut local: libc::tm = unsafe { mem::zeroed() };
    unsafe { libc::localtime_r(&seconds, &mut local) };
    format!(
        "{:02}:{:02}:{:02}",
        local.tm_hour, local.tm_min, local.tm_sec
    )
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
