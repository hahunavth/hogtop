#![allow(dead_code)]

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hogtop::model::{Holder, WaitState};
use hogtop::queue::Record;
use tempfile::TempDir;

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

    pub fn file(&self, name: &str) -> PathBuf {
        self.folder.path().join("work").join(name)
    }

    pub fn hogtop(&self, args: &[&str]) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_hogtop"));
        command.args(args);
        command
    }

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

pub fn send(child: &Child, signal: libc::c_int) {
    // SAFETY: kill only reads its arguments.
    let sent = unsafe { libc::kill(child.id() as libc::pid_t, signal) };
    assert_eq!(sent, 0, "kill: {}", std::io::Error::last_os_error());
}

pub fn status(command: &mut Command) -> ExitStatus {
    finish(&mut command.spawn().expect("the command starts"))
}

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

pub fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

pub fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

pub struct Terminal {
    master: File,
    path: CString,
    output: Arc<Mutex<Vec<u8>>>,
    stop: Arc<AtomicBool>,
    echo: Option<thread::JoinHandle<()>>,
}

/// `ptsname` returns a static buffer, so two tests must not call it at once.
static PTSNAME: Mutex<()> = Mutex::new(());

impl Terminal {
    pub fn open() -> Self {
        // SAFETY: plain calls on a descriptor this function owns.
        let (master, path) = unsafe {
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
            (File::from_raw_fd(master), path)
        };
        // A session leader waits at exit until the terminal's output is
        // read, so keep reading it, and keep it for the tests to see.
        let mut echo = master.try_clone().expect("a second master descriptor");
        let output = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&output);
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let echo = thread::spawn(move || {
            let mut sink = [0; 4096];
            while !stopping.load(Ordering::Relaxed) {
                let mut ready = libc::pollfd {
                    fd: echo.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: poll reads one descriptor this thread owns and writes into `ready`.
                if unsafe { libc::poll(&mut ready, 1, 50) } <= 0 {
                    continue;
                }
                match echo.read(&mut sink) {
                    Ok(0) => break,
                    Ok(read) => seen.lock().unwrap().extend_from_slice(&sink[..read]),
                    Err(_) => break,
                }
            }
        });
        Self {
            master,
            path,
            output,
            stop,
            echo: Some(echo),
        }
    }

    /// Everything the terminal has received so far.
    pub fn output(&self) -> Vec<u8> {
        self.output.lock().unwrap().clone()
    }

    /// Whether the terminal is in raw mode, as crossterm leaves it.
    pub fn is_raw(&self) -> bool {
        // SAFETY: open, tcgetattr and close are plain calls on a descriptor
        // this function owns.
        unsafe {
            let terminal = libc::open(self.path.as_ptr(), libc::O_RDWR | libc::O_NOCTTY);
            if terminal < 0 {
                return false;
            }
            let mut settings: libc::termios = std::mem::zeroed();
            let status = libc::tcgetattr(terminal, &mut settings);
            libc::close(terminal);
            status == 0
                && settings.c_lflag & (libc::ICANON | libc::ECHO) != (libc::ICANON | libc::ECHO)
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
                for fd in [0, 1, 2] {
                    if libc::dup2(terminal, fd) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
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

    /// Closes the terminal as a tab would, so the session's processes get SIGHUP.
    pub fn hangup(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(echo) = self.echo.take() {
            let _ = echo.join();
        }
    }
}
