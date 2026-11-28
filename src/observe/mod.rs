//! Process table, owner resolution, Docker, workload grouping.

mod agents;
mod attribute;
mod docker;
mod heavy;
pub mod http;
mod process;
mod worktree;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sysinfo::{ProcessesToUpdate, System};

pub use agents::{AGENTS, AgentRow, agent_kind};
pub use attribute::{Attribution, ProcessTable, attribute};
pub use docker::{
    Container, DockerReader, Stats, cpu_percent, default_socket_candidates, find_socket,
    parse_containers, parse_info, parse_started_at, parse_stats, socket_candidates,
};
pub use heavy::{HEAVY, HeavyRow, Matches, heavy_label};
pub use process::Proc;
pub use worktree::Worktrees;

use crate::machine;
use crate::model::{DockerReach, Owner, Pid, Snapshot, UnixMillis};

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
        if let Ok(socket) = find_socket(&default_socket_candidates()) {
            // The first read only sets the CPU counters; a failure shows in `observe`.
            let _ = observer.docker.read(&socket);
        }
        Ok(observer)
    }

    pub fn observe(&mut self) -> Snapshot {
        process::refresh_all(&mut self.system);
        let at = now();
        let read = find_socket(&default_socket_candidates()).and_then(|socket| {
            let (vm, containers) = self
                .docker
                .read(&socket)
                .map_err(|error| format!("{error:#}"))?;
            Ok((socket, vm, containers))
        });
        let (docker, docker_vm, containers) = match read {
            Ok((socket, vm, containers)) => (DockerReach::Reached { socket }, Some(vm), containers),
            Err(reason) => (DockerReach::NotReached { reason }, None, Vec::new()),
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
            machine: machine::read(&mut self.system, docker_vm),
            docker,
            workloads,
            sessions,
            unowned,
        }
    }
}

/// The owner of the calling process: its nearest agent ancestor and the
/// worktree of its cwd. The queue uses it to order the line and to match a
/// kept place. It reads only this process's ancestors, not the whole table.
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

/// The process and its ancestors, read one at a time.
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
