//! Process table, owner resolution, Docker, workload grouping.

mod agents;
mod attribute;
mod docker;
mod heavy;
pub mod http;
mod process;
mod shims;
mod worktree;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sysinfo::{ProcessesToUpdate, System};

pub use attribute::{Attribution, ProcessTable, attribute};
pub use docker::{
    Container, CpuReading, DockerReader, Limits, Reading, Stats, cpu_percent, find_socket,
    parse_containers, parse_stats, socket_candidates,
};
pub use heavy::heavy_label;
pub use process::Proc;
pub use worktree::Worktrees;

use crate::machine;
use crate::model::{DockerReach, Owner, Pid, Snapshot, UnixMillis};
use docker::default_socket_candidates;

/// How far apart the two reads of one [`sample`] are. CPU percent is the use
/// between them.
pub const SAMPLE_WINDOW: Duration = Duration::from_millis(250);

/// One sample of the machine: two reads [`SAMPLE_WINDOW`] apart.
pub fn sample() -> anyhow::Result<Snapshot> {
    let mut observer = Observer::new()?;
    std::thread::sleep(SAMPLE_WINDOW.max(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL));
    Ok(observer.observe())
}

/// Keeps the counters between samples, so a live view can call
/// [`Observer::observe`] on each tick and get the use since the last one.
pub struct Observer {
    system: System,
    docker: DockerReader,
}

impl Observer {
    /// Takes the first read. CPU percent in the next [`Observer::observe`]
    /// covers the time since this call.
    pub fn new() -> anyhow::Result<Self> {
        let mut observer = Self {
            system: System::new().map_err(|error| anyhow::anyhow!("{error:?}"))?,
            docker: DockerReader::default(),
        };
        process::refresh_all(&mut observer.system);
        observer.system.refresh_cpu_usage();
        let _ = observer.docker.read(&default_socket_candidates());
        Ok(observer)
    }

    pub fn observe(&mut self) -> Snapshot {
        process::refresh_all(&mut self.system);
        self.system.refresh_cpu_usage();
        let cpu_percent = self.system.global_cpu_usage();
        let at = now();
        let (docker, containers) = match self.docker.read(&default_socket_candidates()) {
            Ok(Reading {
                socket,
                vm,
                containers,
            }) => (DockerReach::Reached { socket, vm }, containers),
            Err(error) => (
                DockerReach::NotReached {
                    reason: format!("{error:#}"),
                },
                Vec::new(),
            ),
        };
        let table = ProcessTable::new(process::table(&self.system));
        let mut worktrees = Worktrees::default();
        let Attribution {
            workloads,
            sessions,
            unowned,
        } = attribute(&table, &containers, at, |folder| worktrees.of(folder));
        Snapshot {
            at,
            machine: machine::read(&mut self.system, cpu_percent),
            docker,
            workloads,
            sessions,
            unowned,
        }
    }
}

/// The owner of the calling process: its nearest agent ancestor and the
/// worktree of its cwd. The queue uses it to order the line and to match a
/// kept place.
pub fn current_owner() -> Owner {
    let me = Pid(std::process::id());
    let table = ProcessTable::new(ancestors(me));
    Owner {
        agent: table
            .get(me)
            .and_then(|process| table.agent_session(process)),
        worktree: std::env::current_dir()
            .ok()
            .and_then(|cwd| Worktrees::default().of(&cwd)),
    }
}

/// Reads the given processes for a view that shows one row's details, keeping
/// one process table between reads. A pid that has exited is left out.
#[derive(Default)]
pub struct Processes {
    system: Option<System>,
}

impl Processes {
    pub fn new() -> Self {
        Self { system: None }
    }

    pub fn of(&mut self, pids: &[Pid]) -> Vec<Proc> {
        let system = match &mut self.system {
            Some(system) => system,
            None => match System::new() {
                Ok(system) => self.system.insert(system),
                Err(_) => return Vec::new(),
            },
        };
        let wanted: Vec<sysinfo::Pid> = pids
            .iter()
            .map(|pid| sysinfo::Pid::from_u32(pid.0))
            .collect();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&wanted),
            false,
            process::refresh_kind(),
        );
        wanted
            .iter()
            .filter_map(|pid| system.process(*pid))
            .map(process::to_proc)
            .collect()
    }
}

fn ancestors(pid: Pid) -> Vec<Proc> {
    let Ok(mut system) = System::new() else {
        return Vec::new();
    };
    let mut chain: Vec<Proc> = Vec::new();
    let mut next = Some(pid);
    while let Some(pid) = next.filter(|pid| chain.iter().all(|seen| seen.pid != *pid)) {
        let sysinfo_pid = sysinfo::Pid::from_u32(pid.0);
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[sysinfo_pid]),
            false,
            process::refresh_kind(),
        );
        let Some(process) = system.process(sysinfo_pid) else {
            break;
        };
        let process = process::to_proc(process);
        next = process.parent;
        chain.push(process);
    }
    chain
}

fn now() -> UnixMillis {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    UnixMillis(since_epoch.as_millis() as u64)
}
