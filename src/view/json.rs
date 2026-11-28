//! `hogtop --once --json`: the view model as a stable document for agents
//! and scripts. DESIGN.md lists the fields; a change that renames or removes
//! one raises `version`.

use std::path::PathBuf;

use serde::Serialize;

use crate::model::{Member, Worktree};

use super::model::{
    Docker, Group, Note, QueueRow, QueueState, QueueSummary, Stack, Totals, View, Who, Work,
};
use super::text::kind_name;

pub const VERSION: u32 = 1;

pub fn document(view: &View) -> String {
    let document = Document {
        version: VERSION,
        at_unix_ms: view.at.0,
        machine: Machine {
            cores: view.header.cores,
            load_1m: view.header.load_1m,
            cpu_percent_of_machine: view.header.cpu_percent,
            memory_used_bytes: view.header.memory.used.0,
            memory_total_bytes: view.header.memory.total.0,
            swap_used_bytes: view.header.swap.used.0,
            swap_total_bytes: view.header.swap.total.0,
        },
        docker: match &view.header.docker {
            Docker::Reached {
                engine,
                socket,
                containers,
            } => DockerDoc::Reached {
                reached: true,
                engine,
                socket: socket.clone(),
                containers: *containers,
            },
            Docker::NotReached { reason } => DockerDoc::NotReached {
                reached: false,
                reason: reason.clone(),
            },
        },
        queue: match &view.header.queue {
            QueueSummary::Read {
                used,
                budget,
                waiting,
            } => QueueDoc::Read {
                read: true,
                used_points: *used,
                budget_points: *budget,
                waiting: *waiting,
                rows: view.queue.iter().map(|row| queue_row(view, row)).collect(),
            },
            QueueSummary::Busy => QueueDoc::NotRead {
                read: false,
                busy: true,
                reason: "another process holds state.lock".into(),
            },
            QueueSummary::NotRead { reason } => QueueDoc::NotRead {
                read: false,
                busy: false,
                reason: reason.clone(),
            },
        },
        sessions: view
            .groups
            .iter()
            .map(|group| session(view, group))
            .collect(),
        stacks: view
            .stacks
            .iter()
            .map(|stack| stack_doc(view, stack))
            .collect(),
        quiet: Quiet {
            sessions: view.quiet.map_or(0, |quiet| quiet.sessions),
            use_: view
                .quiet
                .map(|quiet| quiet.totals)
                .unwrap_or_default()
                .into(),
        },
        unowned: view.unowned.into(),
    };
    serde_json::to_string_pretty(&document).expect("the document has only plain fields")
}

#[derive(Serialize)]
struct Document {
    version: u32,
    at_unix_ms: u64,
    machine: Machine,
    docker: DockerDoc,
    queue: QueueDoc,
    sessions: Vec<Session>,
    stacks: Vec<StackDoc>,
    quiet: Quiet,
    unowned: Use,
}

#[derive(Serialize)]
struct Machine {
    cores: u32,
    load_1m: f64,
    cpu_percent_of_machine: f32,
    memory_used_bytes: u64,
    memory_total_bytes: u64,
    swap_used_bytes: u64,
    swap_total_bytes: u64,
}

#[derive(Serialize)]
#[serde(untagged)]
enum DockerDoc {
    Reached {
        reached: bool,
        engine: &'static str,
        socket: PathBuf,
        containers: usize,
    },
    NotReached {
        reached: bool,
        reason: String,
    },
}

#[derive(Serialize)]
#[serde(untagged)]
enum QueueDoc {
    Read {
        read: bool,
        used_points: u32,
        budget_points: u32,
        waiting: usize,
        rows: Vec<QueueRowDoc>,
    },
    NotRead {
        read: bool,
        busy: bool,
        reason: String,
    },
}

#[derive(Serialize)]
struct Use {
    /// Percent of one core.
    cpu_percent: f32,
    resident_bytes: u64,
    processes: u32,
}

impl From<Totals> for Use {
    fn from(totals: Totals) -> Self {
        Use {
            cpu_percent: totals.cpu_percent,
            resident_bytes: totals.resident.0,
            processes: totals.processes,
        }
    }
}

#[derive(Serialize)]
struct Session {
    kind: &'static str,
    pid: Option<u32>,
    worktree: Option<PathBuf>,
    worktree_name: Option<String>,
    #[serde(flatten)]
    use_: Use,
    workloads: Vec<WorkloadDoc>,
    other: Option<Use>,
}

#[derive(Serialize)]
struct WorkloadDoc {
    label: String,
    worktree: Option<PathBuf>,
    worktree_name: Option<String>,
    #[serde(flatten)]
    use_: Use,
    age_seconds: u64,
    notes: Vec<NoteDoc>,
    via_pid: Option<u32>,
    holder: Option<HolderDoc>,
    pids: Vec<u32>,
}

#[derive(Serialize)]
struct HolderDoc {
    ticket: u64,
    points: u32,
    held_since_unix_ms: u64,
}

#[derive(Serialize)]
struct StackDoc {
    project: String,
    worktree: Option<PathBuf>,
    worktree_name: Option<String>,
    #[serde(flatten)]
    use_: Use,
    age_seconds: u64,
    notes: Vec<NoteDoc>,
    containers: Vec<String>,
}

#[derive(Serialize)]
#[serde(tag = "note", rename_all = "kebab-case")]
enum NoteDoc {
    SkippedQueue,
    Queued,
    Idle { up_seconds: u64 },
    Workers { workers: u32 },
}

impl From<Note> for NoteDoc {
    fn from(note: Note) -> Self {
        match note {
            Note::SkippedQueue => NoteDoc::SkippedQueue,
            Note::Queued => NoteDoc::Queued,
            Note::Idle { up_ms } => NoteDoc::Idle {
                up_seconds: up_ms / 1000,
            },
            Note::Workers(workers) => NoteDoc::Workers { workers },
        }
    }
}

#[derive(Serialize)]
struct Quiet {
    sessions: usize,
    #[serde(flatten)]
    use_: Use,
}

#[derive(Serialize)]
struct QueueRowDoc {
    state: &'static str,
    ticket: u64,
    class: &'static str,
    agent_kind: Option<&'static str>,
    worktree: Option<PathBuf>,
    worktree_name: Option<String>,
    command: String,
    cwd: Option<PathBuf>,
    points: u32,
    since_unix_ms: u64,
    /// How long it has waited, or run.
    elapsed_seconds: u64,
    kept_until_unix_ms: Option<u64>,
}

fn worktree(view: &View, worktree: Option<&Worktree>) -> (Option<PathBuf>, Option<String>) {
    (
        worktree.map(|worktree| worktree.root.clone()),
        worktree.map(|worktree| view.worktree_name(Some(worktree)).to_owned()),
    )
}

fn session(view: &View, group: &Group) -> Session {
    let (path, name) = worktree(view, group.worktree.as_ref());
    let (kind, pid) = match &group.who {
        Who::Agent(session) => (kind_name(session.kind), Some(session.pid.0)),
        Who::You => ("you", None),
    };
    Session {
        kind,
        pid,
        worktree: path,
        worktree_name: name,
        use_: group.totals.into(),
        workloads: group
            .workloads
            .iter()
            .map(|work| workload(view, work))
            .collect(),
        other: group.other.as_ref().map(|other| other.totals.into()),
    }
}

fn workload(view: &View, work: &Work) -> WorkloadDoc {
    let (path, name) = worktree(view, work.worktree.as_ref());
    WorkloadDoc {
        label: work.label.clone(),
        worktree: path,
        worktree_name: name,
        use_: work.totals.into(),
        age_seconds: work.age_ms / 1000,
        notes: work.notes.iter().copied().map(NoteDoc::from).collect(),
        via_pid: work.via.map(|pid| pid.0),
        holder: work.holder.map(|holder| HolderDoc {
            ticket: holder.ticket.0,
            points: holder.points,
            held_since_unix_ms: holder.since.0,
        }),
        pids: work
            .members
            .iter()
            .filter_map(|member| match member {
                Member::Process(pid) => Some(pid.0),
                Member::Container(_) => None,
            })
            .collect(),
    }
}

fn stack_doc(view: &View, stack: &Stack) -> StackDoc {
    let (path, name) = worktree(view, stack.worktree.as_ref());
    StackDoc {
        project: stack.project.0.clone(),
        worktree: path,
        worktree_name: name,
        use_: stack.totals.into(),
        age_seconds: stack.age_ms / 1000,
        notes: stack.notes.iter().copied().map(NoteDoc::from).collect(),
        containers: stack
            .members
            .iter()
            .filter_map(|member| match member {
                Member::Container(id) => Some(id.0.clone()),
                Member::Process(_) => None,
            })
            .collect(),
    }
}

fn queue_row(view: &View, row: &QueueRow) -> QueueRowDoc {
    let (path, name) = worktree(view, row.worktree.as_ref());
    QueueRowDoc {
        state: match row.state {
            QueueState::Running => "running",
            QueueState::Next => "next",
            QueueState::Waiting => "waiting",
            QueueState::Kept { .. } => "kept",
        },
        ticket: row.ticket.0,
        class: match row.agent {
            Some(_) => "agent",
            None => "person",
        },
        agent_kind: row.agent.map(kind_name),
        worktree: path,
        worktree_name: name,
        command: row.command.clone(),
        cwd: row.cwd.clone(),
        points: row.points,
        since_unix_ms: row.since.0,
        elapsed_seconds: row.elapsed_ms / 1000,
        kept_until_unix_ms: match row.state {
            QueueState::Kept { until } => Some(until.0),
            _ => None,
        },
    }
}
