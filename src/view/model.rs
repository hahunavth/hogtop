//! What every output shows, built by one pure function from a sample of the
//! machine, the queue and the time. The live screen, `--once` and
//! `--once --json` all render this model.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::model::{
    AgentKind, AgentSession, Bytes, ComposeProject, Cores, DockerReach, Label, Member, Pid, Sample,
    Snapshot, Ticket, UnixMillis, Usage, WaitState, Waiter, WorkloadKind, Worktree,
};
use crate::queue::{Line, Reading, place_in_line};

/// A session, and the `you` group, under this CPU, in percent of one core,
/// with every workload under it, folds into the quiet row.
pub const QUIET_CPU_PERCENT: f32 = 1.0;

/// A Compose stack under this CPU, in percent of one core, is idle.
pub const IDLE_CPU_PERCENT: f32 = 1.0;

/// The default budget is one point per this many cores.
pub const CORES_PER_POINT: u32 = 4;

/// A command gets a workers note when it has more workers than one per this
/// many cores. A worker is a process besides the command's root.
pub const CORES_PER_WORKER: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Cpu,
    Memory,
}

impl Sort {
    pub fn toggled(self) -> Self {
        match self {
            Sort::Cpu => Sort::Memory,
            Sort::Memory => Sort::Cpu,
        }
    }
}

/// Everything [`build`] reads.
pub struct Inputs<'a> {
    pub snapshot: &'a Snapshot,
    /// The queue's line, or why it could not be read.
    pub queue: &'a Result<Reading, String>,
    pub now: UnixMillis,
    pub load_1m: f64,
    /// The budget a call from this shell would bring.
    pub budget: u32,
    pub sort: Sort,
    pub stack_cpu: &'a StackCpu,
}

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub at: UnixMillis,
    pub sort: Sort,
    pub header: Header,
    /// Agent sessions and the `you` group, sorted, quiet ones left out.
    pub groups: Vec<Group>,
    pub stacks: Vec<Stack>,
    pub quiet: Option<Quiet>,
    pub unowned: Totals,
    pub queue: Vec<QueueRow>,
    names: BTreeMap<PathBuf, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub cores: u32,
    pub load_1m: f64,
    /// Percent of the whole machine, from its global CPU use.
    pub cpu_percent: f32,
    pub memory: Usage,
    pub swap: Usage,
    pub docker: Docker,
    pub queue: QueueSummary,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Docker {
    Reached {
        engine: &'static str,
        socket: PathBuf,
        containers: usize,
    },
    NotReached {
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum QueueSummary {
    Read {
        used: u32,
        budget: u32,
        waiting: usize,
    },
    /// Another process held `state.lock` throughout the read.
    Busy,
    NotRead {
        reason: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Totals {
    /// Percent of one core.
    pub cpu_percent: f32,
    pub resident: Bytes,
    pub processes: u32,
}

impl Default for Totals {
    fn default() -> Self {
        Totals {
            cpu_percent: 0.0,
            resident: Bytes(0),
            processes: 0,
        }
    }
}

impl Totals {
    fn add(self, other: Totals) -> Totals {
        Totals {
            cpu_percent: self.cpu_percent + other.cpu_percent,
            resident: Bytes(self.resident.0 + other.resident.0),
            processes: self.processes + other.processes,
        }
    }
}

impl From<Sample> for Totals {
    fn from(sample: Sample) -> Self {
        Totals {
            cpu_percent: sample.cpu_percent,
            resident: sample.resident,
            processes: sample.processes,
        }
    }
}

/// One agent session, or the person's heavy workloads.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub who: Who,
    pub worktree: Option<Worktree>,
    pub totals: Totals,
    pub workloads: Vec<Work>,
    /// The session's processes in no workload.
    pub other: Option<Other>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Who {
    Agent(AgentSession),
    /// Processes with no agent ancestor.
    You,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Other {
    pub totals: Totals,
    pub members: Vec<Member>,
}

/// A heavy command.
#[derive(Clone, Debug, PartialEq)]
pub struct Work {
    pub label: String,
    pub worktree: Option<Worktree>,
    pub totals: Totals,
    pub since: UnixMillis,
    pub age_ms: u64,
    pub notes: Vec<Note>,
    /// The `hogtop -- <cmd>` call it runs under.
    pub via: Option<Pid>,
    /// The queue's holder whose pid is `via`.
    pub holder: Option<Holding>,
    pub members: Vec<Member>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Holding {
    pub ticket: Ticket,
    pub points: u32,
    pub since: UnixMillis,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stack {
    pub project: ComposeProject,
    pub worktree: Option<Worktree>,
    pub totals: Totals,
    pub since: UnixMillis,
    pub age_ms: u64,
    pub notes: Vec<Note>,
    pub members: Vec<Member>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    /// A heavy command under no `hogtop -- <cmd>` call.
    SkippedQueue,
    /// A heavy command under a `hogtop -- <cmd>` call.
    Queued,
    /// A Compose stack under [`IDLE_CPU_PERCENT`], up this long.
    Idle { up_ms: u64 },
    /// A command with more processes than the default budget: its root and
    /// this many more.
    Workers(u32),
}

impl Note {
    pub fn text(self) -> String {
        match self {
            Note::SkippedQueue => "skipped queue".into(),
            Note::Queued => "queued".into(),
            Note::Idle { up_ms } => format!("idle, up {}", age(up_ms)),
            Note::Workers(count) => format!("{count} workers"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quiet {
    pub sessions: usize,
    pub totals: Totals,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QueueRow {
    pub state: QueueState,
    pub ticket: Ticket,
    /// `None` is the person.
    pub agent: Option<AgentKind>,
    pub worktree: Option<Worktree>,
    /// The full command of a waiter; the tool's name for a holder, whose
    /// record keeps no more.
    pub command: String,
    pub cwd: Option<PathBuf>,
    pub points: u32,
    pub since: UnixMillis,
    /// How long it has waited, or run.
    pub elapsed_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueState {
    Running,
    /// The first waiter in line.
    Next,
    Waiting,
    Kept {
        until: UnixMillis,
    },
}

impl View {
    /// The worktree's folder name, or `parent/name` when another worktree on
    /// screen has the same folder name.
    pub fn worktree_name(&self, worktree: Option<&Worktree>) -> &str {
        worktree
            .and_then(|worktree| self.names.get(&worktree.root))
            .map_or("-", String::as_str)
    }
}

/// The average CPU of each Compose stack over the ticks seen so far. A stack
/// that restarts starts a new average.
#[derive(Debug, Default)]
pub struct StackCpu {
    seen: HashMap<(ComposeProject, UnixMillis), (f64, u32)>,
}

impl StackCpu {
    pub fn record(&mut self, snapshot: &Snapshot) {
        let mut current = HashSet::new();
        for workload in &snapshot.workloads {
            if let WorkloadKind::Compose(project) = &workload.kind {
                let key = (project.clone(), workload.since);
                let (sum, ticks) = self.seen.entry(key.clone()).or_default();
                *sum += f64::from(workload.sample.cpu_percent);
                *ticks += 1;
                current.insert(key);
            }
        }
        self.seen.retain(|key, _| current.contains(key));
    }

    fn average(&self, project: &ComposeProject, since: UnixMillis) -> Option<f32> {
        self.seen
            .get(&(project.clone(), since))
            .map(|(sum, ticks)| (sum / f64::from(*ticks)) as f32)
    }
}

pub fn default_budget(cores: Cores) -> u32 {
    ((cores.performance + cores.efficiency) / CORES_PER_POINT).max(1)
}

pub fn build(inputs: &Inputs) -> View {
    let Inputs {
        snapshot,
        queue,
        now,
        sort,
        ..
    } = *inputs;
    let cores = snapshot.machine.cores.performance + snapshot.machine.cores.efficiency;
    let workers_above = cores / CORES_PER_WORKER;
    let (holders, queue_rows, queue_summary) = match queue {
        Ok(Reading::Line(line)) => {
            let holders = line
                .holders
                .iter()
                .map(|holder| {
                    let holding = Holding {
                        ticket: holder.ticket,
                        points: holder.points.0,
                        since: holder.since,
                    };
                    (holder.pid, holding)
                })
                .collect();
            let (rows, summary) = queue_view(line, now, inputs.budget);
            (holders, rows, summary)
        }
        Ok(Reading::Busy) => (HashMap::new(), Vec::new(), QueueSummary::Busy),
        Err(reason) => (
            HashMap::new(),
            Vec::new(),
            QueueSummary::NotRead {
                reason: reason.clone(),
            },
        ),
    };

    let mut groups: BTreeMap<Option<Pid>, Group> = BTreeMap::new();
    for share in &snapshot.sessions {
        groups.insert(
            Some(share.session.pid),
            Group {
                who: Who::Agent(share.session.clone()),
                worktree: share.worktree.clone(),
                totals: share.sample.into(),
                workloads: Vec::new(),
                other: (share.sample.processes > 0).then(|| Other {
                    totals: share.sample.into(),
                    members: share.members.clone(),
                }),
            },
        );
    }
    let mut stacks = Vec::new();
    for workload in &snapshot.workloads {
        let totals = Totals::from(workload.sample);
        let age_ms = now.0.saturating_sub(workload.since.0);
        match &workload.kind {
            WorkloadKind::Command { label, via } => {
                let mut notes = vec![match via {
                    Some(_) => Note::Queued,
                    None => Note::SkippedQueue,
                }];
                let workers = workload.sample.processes.saturating_sub(1);
                if workers > workers_above {
                    notes.push(Note::Workers(workers));
                }
                let work = Work {
                    label: label.clone(),
                    worktree: workload.owner.worktree.clone(),
                    totals,
                    since: workload.since,
                    age_ms,
                    notes,
                    via: *via,
                    holder: via.and_then(|via| holders.get(&via).copied()),
                    members: workload.members.clone(),
                };
                let session = workload.owner.agent.as_ref();
                let group = groups
                    .entry(session.map(|session| session.pid))
                    .or_insert_with(|| Group {
                        who: session.map_or(Who::You, |session| Who::Agent(session.clone())),
                        worktree: match session {
                            Some(_) => workload.owner.worktree.clone(),
                            None => None,
                        },
                        totals: Totals::default(),
                        workloads: Vec::new(),
                        other: None,
                    });
                group.totals = group.totals.add(totals);
                group.workloads.push(work);
            }
            WorkloadKind::Compose(project) => {
                let cpu = inputs
                    .stack_cpu
                    .average(project, workload.since)
                    .unwrap_or(workload.sample.cpu_percent);
                stacks.push(Stack {
                    project: project.clone(),
                    worktree: workload.owner.worktree.clone(),
                    totals,
                    since: workload.since,
                    age_ms,
                    notes: (cpu < IDLE_CPU_PERCENT)
                        .then_some(Note::Idle { up_ms: age_ms })
                        .into_iter()
                        .collect(),
                    members: workload.members.clone(),
                });
            }
        }
    }

    let key = |totals: &Totals| match sort {
        Sort::Cpu => totals.cpu_percent as f64,
        Sort::Memory => totals.resident.0 as f64,
    };
    let mut shown = Vec::new();
    let mut quiet: Option<Quiet> = None;
    for mut group in groups.into_values() {
        let workloads_quiet = group
            .workloads
            .iter()
            .all(|work| work.totals.cpu_percent < QUIET_CPU_PERCENT);
        if group.totals.cpu_percent < QUIET_CPU_PERCENT && workloads_quiet {
            let folded = quiet.get_or_insert(Quiet {
                sessions: 0,
                totals: Totals::default(),
            });
            folded.sessions += 1;
            folded.totals = folded.totals.add(group.totals);
            continue;
        }
        group
            .workloads
            .sort_by(|a, b| key(&b.totals).total_cmp(&key(&a.totals)));
        shown.push(group);
    }
    shown.sort_by(|a, b| key(&b.totals).total_cmp(&key(&a.totals)));
    stacks.sort_by(|a, b| key(&b.totals).total_cmp(&key(&a.totals)));

    let unowned = Totals::from(snapshot.unowned.sample);
    let containers = snapshot
        .workloads
        .iter()
        .flat_map(|workload| &workload.members)
        .chain(&snapshot.unowned.members)
        .filter(|member| matches!(member, Member::Container(_)))
        .count();

    let mut view = View {
        at: snapshot.at,
        sort,
        header: Header {
            cores,
            load_1m: inputs.load_1m,
            cpu_percent: snapshot.machine.cpu_percent,
            memory: snapshot.machine.memory,
            swap: snapshot.machine.swap,
            docker: match &snapshot.docker {
                DockerReach::Reached { socket, .. } => Docker::Reached {
                    engine: engine(socket),
                    socket: socket.clone(),
                    containers,
                },
                DockerReach::NotReached { reason } => Docker::NotReached {
                    reason: reason.clone(),
                },
            },
            queue: queue_summary,
        },
        groups: shown,
        stacks,
        quiet,
        unowned,
        queue: queue_rows,
        names: BTreeMap::new(),
    };
    view.names = worktree_names(&view);
    view
}

fn queue_view(line: &Line, now: UnixMillis, own_budget: u32) -> (Vec<QueueRow>, QueueSummary) {
    let budget = line
        .holders
        .iter()
        .map(|holder| holder.budget.0)
        .chain(line.waiting.iter().map(|waiter| waiter.budget.0))
        .fold(own_budget, u32::min);
    let elapsed = |since: UnixMillis| now.0.saturating_sub(since.0);
    let mut holders: Vec<_> = line.holders.iter().collect();
    holders.sort_by_key(|holder| holder.ticket);
    let mut waiting: Vec<_> = line.waiting.iter().collect();
    waiting.sort_by_key(|waiter| place_in_line(waiter));
    let mut kept: Vec<_> = line.kept.iter().collect();
    kept.sort_by_key(|waiter| place_in_line(waiter));

    let mut rows: Vec<QueueRow> = holders
        .into_iter()
        .map(|holder| QueueRow {
            state: QueueState::Running,
            ticket: holder.ticket,
            agent: holder.owner.agent.as_ref().map(|session| session.kind),
            worktree: holder.owner.worktree.clone(),
            command: match &holder.label {
                Label::Command(name) => name.clone(),
                Label::Compose(project) => project.0.clone(),
            },
            cwd: None,
            points: holder.points.0,
            since: holder.since,
            elapsed_ms: elapsed(holder.since),
        })
        .collect();
    let waiter_row = |waiter: &Waiter, state| QueueRow {
        state,
        ticket: waiter.ticket,
        agent: waiter.owner.agent.as_ref().map(|session| session.kind),
        worktree: waiter.owner.worktree.clone(),
        command: waiter.command.join(" "),
        cwd: Some(waiter.cwd.clone()),
        points: waiter.points.0.min(budget),
        since: waiter.since,
        elapsed_ms: elapsed(waiter.since),
    };
    for (place, waiter) in waiting.iter().enumerate() {
        let state = match place {
            0 => QueueState::Next,
            _ => QueueState::Waiting,
        };
        rows.push(waiter_row(waiter, state));
    }
    for waiter in kept {
        let until = match waiter.state {
            WaitState::Kept { until } => until,
            WaitState::Waiting => now,
        };
        rows.push(waiter_row(waiter, QueueState::Kept { until }));
    }
    let summary = QueueSummary::Read {
        used: line.holders.iter().map(|holder| holder.points.0).sum(),
        budget,
        waiting: line.waiting.len(),
    };
    (rows, summary)
}

/// Names the engine from its socket's path.
fn engine(socket: &Path) -> &'static str {
    const ENGINES: &[(&str, &str)] = &[
        ("orbstack", "OrbStack"),
        ("colima", "Colima"),
        ("podman", "Podman"),
        ("rancher", "Rancher Desktop"),
        (".rd/", "Rancher Desktop"),
        (".docker/run", "Docker Desktop"),
        ("docker.raw.sock", "Docker Desktop"),
        ("lima", "Lima"),
    ];
    let path = socket.to_string_lossy().to_lowercase();
    ENGINES
        .iter()
        .find(|(part, _)| path.contains(part))
        .map_or("Docker", |(_, name)| name)
}

fn worktree_names(view: &View) -> BTreeMap<PathBuf, String> {
    let roots: HashSet<&Path> = view
        .groups
        .iter()
        .flat_map(|group| {
            group
                .workloads
                .iter()
                .map(|work| work.worktree.as_ref())
                .chain([group.worktree.as_ref()])
        })
        .chain(view.stacks.iter().map(|stack| stack.worktree.as_ref()))
        .chain(view.queue.iter().map(|row| row.worktree.as_ref()))
        .flatten()
        .map(|worktree| worktree.root.as_path())
        .collect();
    let base = |root: &Path| -> String {
        root.file_name().map_or_else(
            || root.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
    };
    let mut by_base: HashMap<String, usize> = HashMap::new();
    for root in &roots {
        *by_base.entry(base(root)).or_default() += 1;
    }
    roots
        .into_iter()
        .map(|root| {
            let name = base(root);
            let shown = match (by_base[&name], root.parent().and_then(Path::file_name)) {
                (1, _) | (_, None) => name,
                (_, Some(parent)) => format!("{}/{name}", parent.to_string_lossy()),
            };
            (root.to_path_buf(), shown)
        })
        .collect()
}

/// A short age: `12s`, `4m`, `21h`, `3d`.
pub fn age(ms: u64) -> String {
    let seconds = ms / 1000;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..172_800 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86_400),
    }
}
