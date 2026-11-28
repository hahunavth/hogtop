//! Owner resolution and workload grouping: a pure function from one process
//! table and one container list to workloads, session shares and the unowned share.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::model::{
    AgentSession, Bytes, ComposeProject, Member, Owner, Pid, Sample, SessionShare, UnixMillis,
    UnownedShare, Workload, WorkloadKind, Worktree,
};

use super::agents::agent_kind;
use super::docker::Container;
use super::heavy::{heavy_label, is_queue_wrapper};
use super::process::Proc;
use super::shims::shim_container;

/// The processes of one sample, by pid.
pub struct ProcessTable {
    by_pid: HashMap<Pid, Proc>,
}

impl ProcessTable {
    pub fn new(processes: impl IntoIterator<Item = Proc>) -> Self {
        Self {
            by_pid: processes
                .into_iter()
                .map(|process| (process.pid, process))
                .collect(),
        }
    }

    pub fn get(&self, pid: Pid) -> Option<&Proc> {
        self.by_pid.get(&pid)
    }

    /// The parent, unless its pid was reused: a parent never starts after its child.
    fn parent(&self, process: &Proc) -> Option<&Proc> {
        let parent = self.by_pid.get(&process.parent?)?;
        (parent.pid != process.pid && parent.started_at <= process.started_at).then_some(parent)
    }

    /// The process, then its ancestors, nearest first.
    fn lineage<'a>(&'a self, process: &'a Proc) -> impl Iterator<Item = &'a Proc> {
        std::iter::successors(Some(process), |process| self.parent(process)).take(self.by_pid.len())
    }

    /// The session of the nearest agent at or above the process.
    pub fn agent_session(&self, process: &Proc) -> Option<AgentSession> {
        self.lineage(process).find_map(|ancestor| {
            agent_kind(ancestor).map(|kind| AgentSession {
                pid: ancestor.pid,
                started_at: ancestor.started_at,
                kind,
            })
        })
    }

    /// Whether the process runs inside one of these containers: a runtime
    /// shim of one of them is among its ancestors.
    fn in_container(&self, process: &Proc, containers: &HashSet<&str>) -> bool {
        self.lineage(process)
            .skip(1)
            .filter_map(shim_container)
            .any(|id| containers.contains(id))
    }

    /// The process, then its ancestors up to but not including its agent.
    fn below_agent<'a>(&'a self, process: &'a Proc) -> impl Iterator<Item = &'a Proc> {
        self.lineage(process)
            .take_while(|ancestor| agent_kind(ancestor).is_none())
    }

    /// The topmost heavy command at or above the process and below its agent.
    /// An agent is never part of a workload.
    fn workload_root<'a>(&'a self, process: &'a Proc) -> Option<(&'a Proc, &'static str)> {
        self.below_agent(process)
            .filter_map(|ancestor| heavy_label(ancestor).map(|label| (ancestor, label)))
            .last()
    }

    /// The outermost `hogtop -- <cmd>` above the process and below its agent.
    /// A nested call runs inside the outer call's slot, so the outer one is
    /// the call the queue holds.
    fn queue_wrapper(&self, process: &Proc) -> Option<Pid> {
        self.below_agent(process)
            .skip(1)
            .filter(|ancestor| is_queue_wrapper(ancestor))
            .last()
            .map(|wrapper| wrapper.pid)
    }
}

pub struct Attribution {
    /// Heaviest CPU first.
    pub workloads: Vec<Workload>,
    /// Heaviest CPU first.
    pub sessions: Vec<SessionShare>,
    pub unowned: UnownedShare,
}

/// Puts each process and each container into exactly one workload, one agent
/// session's share, or the unowned share. A process inside a listed container
/// is left to that container, whose stats count it.
pub fn attribute(
    table: &ProcessTable,
    containers: &[Container],
    at: UnixMillis,
    mut worktree_of: impl FnMut(&Path) -> Option<Worktree>,
) -> Attribution {
    let mut commands: BTreeMap<Pid, (&'static str, Tally)> = BTreeMap::new();
    let mut sessions: BTreeMap<Pid, (AgentSession, Tally)> = BTreeMap::new();
    let mut projects: BTreeMap<&ComposeProject, (Option<&PathBuf>, UnixMillis, Tally)> =
        BTreeMap::new();
    let mut unowned = Tally::default();
    let listed: HashSet<&str> = containers
        .iter()
        .map(|container| container.id.0.as_str())
        .collect();

    for process in table.by_pid.values() {
        if table.in_container(process, &listed) {
            continue;
        }
        if let Some((root, label)) = table.workload_root(process) {
            commands
                .entry(root.pid)
                .or_insert((label, Tally::default()))
                .1
                .add_process(process);
        } else if let Some(session) = table.agent_session(process) {
            sessions
                .entry(session.pid)
                .or_insert((session, Tally::default()))
                .1
                .add_process(process);
        } else {
            unowned.add_process(process);
        }
    }
    for container in containers {
        match &container.project {
            Some(project) => {
                let (_, since, tally) = projects.entry(project).or_insert((
                    container.working_dir.as_ref(),
                    container.started_at,
                    Tally::default(),
                ));
                *since = (*since).min(container.started_at);
                tally.add_container(container);
            }
            None => unowned.add_container(container),
        }
    }

    let mut worktree_of_cwd = |process: &Proc| process.cwd.as_deref().and_then(&mut worktree_of);
    let mut workloads: Vec<Workload> = commands
        .into_iter()
        .map(|(root, (label, tally))| {
            let root = &table.by_pid[&root];
            let (members, sample) = tally.finish(at);
            Workload {
                owner: Owner {
                    agent: table.agent_session(root),
                    worktree: worktree_of_cwd(root),
                },
                kind: WorkloadKind::Command {
                    label: label.to_owned(),
                    via: table.queue_wrapper(root),
                },
                since: root.started_at,
                members,
                sample,
            }
        })
        .collect();
    let mut sessions: Vec<SessionShare> = sessions
        .into_values()
        .map(|(session, tally)| {
            let (members, sample) = tally.finish(at);
            SessionShare {
                worktree: worktree_of_cwd(&table.by_pid[&session.pid]),
                session,
                members,
                sample,
            }
        })
        .collect();
    workloads.extend(
        projects
            .into_iter()
            .map(|(project, (working_dir, since, tally))| {
                let (members, sample) = tally.finish(at);
                Workload {
                    owner: Owner {
                        agent: None,
                        worktree: working_dir.and_then(|dir| worktree_of(dir)),
                    },
                    kind: WorkloadKind::Compose(project.clone()),
                    since,
                    members,
                    sample,
                }
            }),
    );

    workloads.sort_by(|a, b| b.sample.cpu_percent.total_cmp(&a.sample.cpu_percent));
    sessions.sort_by(|a, b| b.sample.cpu_percent.total_cmp(&a.sample.cpu_percent));
    let (members, sample) = unowned.finish(at);
    Attribution {
        workloads,
        sessions,
        unowned: UnownedShare { members, sample },
    }
}

#[derive(Default)]
struct Tally {
    members: Vec<Member>,
    cpu_percent: f32,
    resident: u64,
    processes: u32,
}

impl Tally {
    fn add_process(&mut self, process: &Proc) {
        self.members.push(Member::Process(process.pid));
        self.cpu_percent += process.cpu_percent;
        self.resident += process.resident.0;
        self.processes += 1;
    }

    fn add_container(&mut self, container: &Container) {
        self.members.push(Member::Container(container.id.clone()));
        self.cpu_percent += container.cpu_percent;
        self.resident += container.resident.0;
        self.processes += container.processes;
    }

    fn finish(mut self, at: UnixMillis) -> (Vec<Member>, Sample) {
        self.members.sort();
        let sample = Sample {
            at,
            cpu_percent: self.cpu_percent,
            resident: Bytes(self.resident),
            processes: self.processes,
        };
        (self.members, sample)
    }
}
