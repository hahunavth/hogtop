//! A queue of its own for each test: a temporary `HOGTOP_HOME`, a budget, and a
//! work folder the commands write their marks into.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use hogtop::model::WaitState;
use hogtop::queue::State;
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_hogtop"));
        command
            .args(args)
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

    /// Waits until `count` waiters are in line and not kept.
    pub fn wait_for_waiters(&self, count: usize) {
        let path = self.home().join("state.json");
        wait_until(&format!("{count} waiters in line"), || {
            let Ok(bytes) = std::fs::read(&path) else {
                return false;
            };
            let state: State = serde_json::from_slice(&bytes).expect("state.json parses");
            let waiting = state
                .waiters
                .iter()
                .filter(|waiter| waiter.state == WaitState::Waiting)
                .count();
            waiting == count
        });
    }
}

pub fn wait_until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < GIVE_UP_AFTER,
            "gave up waiting until {what}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}
