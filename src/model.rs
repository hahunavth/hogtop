//! The data model shared by the view and the queue. Each sample of the
//! machine builds it again.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The default budget is one point per this many cores.
pub const CORES_PER_POINT: u64 = 4;

/// A count of bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Bytes(pub u64);

/// Milliseconds since the Unix epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct UnixMillis(pub u64);

/// A process id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Pid(pub u32);

/// A share of the queue's budget. The budget defaults to a quarter of the cores.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u32")]
pub struct BudgetPoints(pub u32);

impl TryFrom<u32> for BudgetPoints {
    type Error = &'static str;

    fn try_from(points: u32) -> Result<Self, Self::Error> {
        match points {
            0 => Err("budget points start at 1"),
            points => Ok(Self(points)),
        }
    }
}

impl BudgetPoints {
    /// `HOGTOP_BUDGET`, or the default for a machine with `cores` cores.
    pub fn from_env(cores: u64) -> anyhow::Result<Self> {
        match std::env::var("HOGTOP_BUDGET") {
            Ok(value) => match value.parse::<u32>() {
                Ok(points) if points > 0 => Ok(BudgetPoints(points)),
                _ => anyhow::bail!("HOGTOP_BUDGET must be a whole number above 0, not {value:?}"),
            },
            Err(_) => Ok(BudgetPoints((cores / CORES_PER_POINT).max(1) as u32)),
        }
    }
}

/// The machine the samples come from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub cores: Cores,
    /// Percent of the whole machine, from its global CPU use over the sample
    /// window.
    pub cpu_percent: f32,
    pub memory: Usage,
    pub swap: Usage,
}

/// Machines without a performance/efficiency split report every core as performance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cores {
    pub performance: u32,
    pub efficiency: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub used: Bytes,
    pub total: Bytes,
}

/// The limits of the Docker engine's VM, which can be less than the host's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerVm {
    pub cpus: u32,
    pub memory: Bytes,
}

/// Who a workload, holder or waiter belongs to. Both parts are optional: a
/// person's shell outside any repository has neither.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Owner {
    pub agent: Option<AgentSession>,
    pub worktree: Option<Worktree>,
}

impl Owner {
    /// A command is from a person when no agent process is among its ancestors.
    pub fn class(&self) -> Class {
        match self.agent {
            Some(_) => Class::Agent,
            None => Class::Person,
        }
    }
}

/// The nearest ancestor process that is an agent. Pid and start time together
/// tell a session apart from a later process that reuses the pid.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AgentSession {
    pub pid: Pid,
    pub started_at: UnixMillis,
    pub kind: AgentKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentKind {
    Claude,
    Codex,
    Opencode,
    Gemini,
    CursorAgent,
}

/// The git top-level folder of a process cwd or of a Compose working_dir.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Worktree {
    pub root: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ComposeProject(pub String);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ContainerId(pub String);

/// The processes and containers of one heavy command or one Compose project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Workload {
    pub owner: Owner,
    pub kind: WorkloadKind,
    /// Start of the root process, or the earliest start of the project's running containers.
    pub since: UnixMillis,
    pub members: Vec<Member>,
    /// `processes` is the worker fan-out: every process of the command, or every
    /// process inside the project's containers.
    pub sample: Sample,
}

impl Workload {
    pub fn label(&self) -> Label {
        match &self.kind {
            WorkloadKind::Command { label, .. } => Label::Command(label.clone()),
            WorkloadKind::Compose(project) => Label::Compose(project.clone()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkloadKind {
    Command {
        /// The tool: vitest, playwright, cargo.
        label: String,
        /// The outermost `hogtop -- <cmd>` wrapper process between the command
        /// and its agent. A queue holder records this pid. `None` means the
        /// command skipped the queue.
        via: Option<Pid>,
    },
    Compose(ComposeProject),
}

/// One sample of the machine. Each process and each container is a member of
/// exactly one workload, one session share, or the unowned share.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub at: UnixMillis,
    pub machine: Machine,
    pub docker: DockerReach,
    pub workloads: Vec<Workload>,
    /// Per agent session, its processes that are in no workload.
    pub sessions: Vec<SessionShare>,
    /// Processes with no agent ancestor and in no workload, and containers of no
    /// Compose project.
    pub unowned: UnownedShare,
}

/// The processes of one agent session that are in no workload.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionShare {
    pub session: AgentSession,
    /// The worktree of the agent's cwd.
    pub worktree: Option<Worktree>,
    pub members: Vec<Member>,
    pub sample: Sample,
}

/// Use that has no owner.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnownedShare {
    pub members: Vec<Member>,
    pub sample: Sample,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DockerReach {
    Reached {
        socket: PathBuf,
        vm: DockerVm,
    },
    /// The sample has no containers; the reason says which sockets were tried.
    NotReached {
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Label {
    /// A heavy command, named by its tool: vitest, playwright, cargo.
    Command(String),
    Compose(ComposeProject),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Member {
    Process(Pid),
    Container(ContainerId),
}

impl Member {
    pub fn as_process(&self) -> Option<Pid> {
        match self {
            Member::Process(pid) => Some(*pid),
            Member::Container(_) => None,
        }
    }

    pub fn as_container(&self) -> Option<&ContainerId> {
        match self {
            Member::Container(id) => Some(id),
            Member::Process(_) => None,
        }
    }
}

/// The use of one workload at one time.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub at: UnixMillis,
    /// Percent of one core, so a workload on four busy cores reads 400.
    pub cpu_percent: f32,
    pub resident: Bytes,
    pub processes: u32,
}

/// A named budget that holders share.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Pool(pub String);

/// Names one holder or waiter record, and its liveness file in `live/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Ticket(pub u64);

/// A record in `live/<ticket>.json` that holds budget points.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    pub ticket: Ticket,
    pub pool: Pool,
    pub points: BudgetPoints,
    /// The budget of the caller.
    pub budget: BudgetPoints,
    /// The hogtop process that waited for the slot.
    pub pid: Pid,
    pub owner: Owner,
    pub label: Label,
    pub since: UnixMillis,
    pub liveness: Liveness,
}

/// What keeps a holder's points taken.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Liveness {
    /// The holder process, and every child that inherited it, keeps the
    /// `flock` on the ticket's file in `live/`.
    Lock,
    /// `hold --while <pid>`.
    Pid(Pid),
    /// `hold --compose <project>`: at least one container of the project runs.
    Compose(ComposeProject),
}

/// A record in `live/<ticket>.json` that waits for points.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiter {
    pub ticket: Ticket,
    pub pool: Pool,
    /// The cost the caller asked for. A cost above the budget takes the whole budget.
    pub points: BudgetPoints,
    /// The budget of the caller.
    pub budget: BudgetPoints,
    pub owner: Owner,
    /// With the owner and the command, the cwd lets a later call take back a kept place.
    pub cwd: PathBuf,
    pub command: Vec<String>,
    /// Arrival time, for display.
    pub since: UnixMillis,
    pub state: WaitState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WaitState {
    /// The waiter process keeps the `flock` on the ticket's file in `live/`.
    Waiting,
    /// The waiter reached `--max-wait` and exited with 75; its place is kept until then.
    Kept { until: UnixMillis },
}

/// Persons go ahead of agents in the line, so `Person` orders first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Class {
    Person,
    Agent,
}
