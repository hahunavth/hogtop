//! One row of the process table, and reading it through sysinfo.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::model::{Bytes, Pid, UnixMillis};

/// A process as one sample sees it. Tests load recorded tables of these.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proc {
    pub pid: Pid,
    pub parent: Option<Pid>,
    /// The kernel's name for the process: `node`, `claude`, `zsh`.
    pub name: String,
    pub argv: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub started_at: UnixMillis,
    /// Percent of one core since the previous refresh.
    pub cpu_percent: f32,
    pub resident: Bytes,
}

impl Proc {
    /// The name it was started as: the file name of `argv[0]`, or the kernel's
    /// name when the arguments are unreadable. A multi-call binary runs as
    /// `argv[0]`: Claude Code starts its bundled grep as the `claude`
    /// executable with `argv[0]` `ugrep`, and that grep is no agent.
    pub fn invoked_as(&self) -> &str {
        self.argv
            .first()
            .map_or(self.name.as_str(), |argv0| file_name(argv0))
    }

    /// The names this process runs as: [`Proc::invoked_as`], and, when an
    /// interpreter runs a script, the script's file name.
    /// `node /usr/local/bin/codex` runs as `node` and `codex`.
    pub fn executables(&self) -> impl Iterator<Item = &str> {
        let script = self
            .interpreted()
            .then(|| self.argv.get(1).map(|arg| file_name(arg)))
            .flatten();
        std::iter::once(self.invoked_as()).chain(script)
    }

    /// Whether `name` is one of [`Proc::executables`].
    pub fn runs_as(&self, name: &str) -> bool {
        self.executables().any(|it| it == name)
    }

    /// The arguments after `argv[0]`.
    pub fn args(&self) -> impl Iterator<Item = &str> {
        self.argv.iter().skip(1).map(String::as_str)
    }

    /// Whether the process is a script interpreter, so its arguments name the program.
    pub fn interpreted(&self) -> bool {
        let name = self.invoked_as();
        INTERPRETERS.contains(&name) || name.starts_with("python")
    }
}

const INTERPRETERS: &[&str] = &["node", "bun", "deno"];

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// What every refresh reads. The cwd and argv change when a shell runs `cd`
/// or `exec`, so they are read every time.
pub(crate) fn refresh_kind() -> ProcessRefreshKind {
    ProcessRefreshKind::nothing()
        .with_cpu()
        .with_memory()
        .with_cwd(UpdateKind::Always)
        .with_cmd(UpdateKind::Always)
        .without_tasks()
}

/// Refreshes every process. CPU percent covers the time since the previous call.
pub(crate) fn refresh_all(system: &mut System) {
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind());
}

/// The process table as of the last refresh.
pub(crate) fn table(system: &System) -> Vec<Proc> {
    system
        .processes()
        .values()
        .filter(|process| process.thread_kind().is_none())
        .map(to_proc)
        .collect()
}

pub(crate) fn to_proc(process: &sysinfo::Process) -> Proc {
    Proc {
        pid: Pid(process.pid().as_u32()),
        parent: process.parent().map(|parent| Pid(parent.as_u32())),
        name: process.name().to_string_lossy().into_owned(),
        argv: process
            .cmd()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect(),
        cwd: process.cwd().map(Path::to_path_buf),
        started_at: UnixMillis(process.start_time() * 1000),
        cpu_percent: process.cpu_usage(),
        resident: Bytes(process.memory()),
    }
}
