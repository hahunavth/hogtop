//! A queue of its own for each test: a temporary `HOGTOP_HOME`, a budget, and a
//! work folder the commands write their marks into.

#![allow(dead_code)]

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use hogtop::model::{Holder, WaitState};
use hogtop::queue::Record;
use tempfile::TempDir;

/// A safety net so a broken queue fails the test instead of hanging it.
const GIVE_UP_AFTER: Duration = Duration::from_secs(60);

pub struct TestQueue {
    folder: TempDir,
    budget: u32,
}

impl TestQueue {
    pub fn new(budget: u32) -> Self {
        let folder = tempfile::tempdir().expect("temporary folder");
        std::fs::create_dir(folder.path().join("work")).expect("work folder");
        Self { folder, budget }
    }

    pub fn home(&self) -> PathBuf {
        self.folder.path().join("home")
    }

    /// A file in the work folder, where every command runs.
    pub fn file(&self, name: &str) -> PathBuf {
        self.folder.path().join("work").join(name)
    }

    /// `hogtop <args>` in the work folder, outside any held slot, with no
    /// worker variable from the environment of the test.
    pub fn hogtop(&self, args: &[&str]) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_hogtop"));
        command.args(args);
        command
    }

    /// `program` with the folder and environment of `hogtop`.
    pub fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(self.folder.path().join("work"))
            .env("HOGTOP_HOME", self.home())
            .env("HOGTOP_BUDGET", self.budget.to_string())
            .env_remove("HOGTOP_HELD");
        for name in [
            "HOGTOP_CPUS",
            "VITEST_MAX_WORKERS",
            "CARGO_BUILD_JOBS",
            "GOMAXPROCS",
        ] {
            command.env_remove(name);
        }
        command
    }

    /// A shell command run through hogtop that touches `<name>.started`, then
    /// holds its slot until the file `<name>.release` exists. It also stops
    /// when the test's folder is gone, so a failed test leaves no process.
    pub fn blocker(&self, name: &str) -> Command {
        let script = format!(
            "touch {name}.started; while [ -f {name}.started ] && [ ! -f {name}.release ]; do sleep 0.01; done; touch {name}.ended"
        );
        self.hogtop(&["--", "sh", "-c", &script])
    }

    pub fn release(&self, name: &str) {
        std::fs::write(self.file(&format!("{name}.release")), "").expect("release file");
    }

    pub fn wait_for_file(&self, name: &str) {
        let path = self.file(name);
        wait_until(&format!("{} exists", path.display()), || path.exists());
    }

    /// The records in `live/`, read without the queue's lock.
    pub fn records(&self) -> Vec<Record> {
        let Ok(entries) = std::fs::read_dir(self.home().join("live")) else {
            return Vec::new();
        };
        entries
            .map(|entry| entry.expect("a folder entry").path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "json")
            })
            .filter_map(|path| std::fs::read(path).ok())
            .map(|bytes| serde_json::from_slice(&bytes).expect("a record parses"))
            .collect()
    }

    pub fn holders(&self) -> Vec<Holder> {
        self.records()
            .into_iter()
            .filter_map(|record| match record {
                Record::Holder(holder) => Some(holder),
                Record::Waiter(_) => None,
            })
            .collect()
    }

    /// Waits until `count` waiters are in line and not kept.
    pub fn wait_for_waiters(&self, count: usize) {
        wait_until(&format!("{count} waiters in line"), || {
            let waiting = self
                .records()
                .iter()
                .filter(|record| {
                    matches!(record, Record::Waiter(waiter) if waiter.state == WaitState::Waiting)
                })
                .count();
            waiting == count
        });
    }
}

pub fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < GIVE_UP_AFTER,
            "gave up waiting until {what}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// Waits for `child` to exit. Past `GIVE_UP_AFTER` it kills the child and
/// fails the test, so a broken queue never hangs the suite.
pub fn finish(child: &mut Child) -> ExitStatus {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("the child can be waited for") {
            return status;
        }
        if start.elapsed() > GIVE_UP_AFTER {
            let _ = child.kill();
            let _ = child.wait();
            panic!("gave up waiting for process {} to exit", child.id());
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// kill(2): the signal goes to that one process, as an agent sends it.
pub fn send(child: &Child, signal: libc::c_int) {
    // SAFETY: kill only reads its arguments.
    let sent = unsafe { libc::kill(child.id() as libc::pid_t, signal) };
    assert_eq!(sent, 0, "kill: {}", std::io::Error::last_os_error());
}

/// `Command::status` with the deadline of `finish`.
pub fn status(command: &mut Command) -> ExitStatus {
    finish(&mut command.spawn().expect("the command starts"))
}

/// `Command::output` with the deadline of `finish`.
pub fn output(command: &mut Command) -> Output {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the command starts");
    let stdout = drain(child.stdout.take().expect("piped stdout"));
    let stderr = drain(child.stderr.take().expect("piped stderr"));
    let status = finish(&mut child);
    Output {
        status,
        stdout: stdout.join().expect("stdout is read"),
        stderr: stderr.join().expect("stderr is read"),
    }
}

fn drain(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        bytes
    })
}

/// What the command printed, trimmed.
pub fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

pub fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// A pseudo-terminal, as a terminal app opens for its shell.
pub struct Terminal {
    master: File,
    path: CString,
}

/// `ptsname` returns a static buffer, so two tests must not call it at once.
static PTSNAME: Mutex<()> = Mutex::new(());

impl Terminal {
    pub fn open() -> Self {
        // SAFETY: plain calls on a descriptor this function owns.
        unsafe {
            let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC);
            assert!(
                master >= 0,
                "posix_openpt: {}",
                std::io::Error::last_os_error()
            );
            assert_eq!(libc::grantpt(master), 0, "grantpt");
            assert_eq!(libc::unlockpt(master), 0, "unlockpt");
            let path = {
                let _guard = PTSNAME.lock().unwrap();
                CStr::from_ptr(libc::ptsname(master)).to_owned()
            };
            let master = File::from_raw_fd(master);
            // The terminal echoes what is typed. Nobody reads that echo, and
            // a session leader would wait at exit until it is read.
            let mut echo = master.try_clone().expect("a second master descriptor");
            thread::spawn(move || {
                let mut sink = [0; 256];
                while matches!(echo.read(&mut sink), Ok(1..)) {}
            });
            Self { master, path }
        }
    }

    /// Starts `command` as the leader of a new session, with this terminal as
    /// its controlling terminal and its stdin, and its process group in the
    /// foreground, as a shell runs a command typed at the prompt.
    pub fn spawn(&self, command: &mut Command) -> Child {
        let path = self.path.clone();
        // SAFETY: setsid, open, ioctl, dup2 and close are async-signal-safe.
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let terminal = libc::open(path.as_ptr(), libc::O_RDWR);
                if terminal < 0 || libc::ioctl(terminal, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // The command reads the terminal, which also keeps it open.
                if libc::dup2(terminal, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                libc::close(terminal);
                Ok(())
            });
        }
        command.spawn().expect("the command starts")
    }

    /// Types Ctrl-C, which the terminal sends as SIGINT to its foreground
    /// process group.
    pub fn press_ctrl_c(&mut self) {
        self.master
            .write_all(&[0x03])
            .expect("the terminal takes Ctrl-C");
    }
}
