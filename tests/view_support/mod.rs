#![allow(dead_code)]

use std::path::PathBuf;

use hogtop::model::{
    AgentKind, AgentSession, BudgetPoints, Bytes, ComposeProject, ContainerId, Cores, DockerReach,
    DockerVm, Holder, Label, Liveness, Machine, Member, Owner, Pid, Pool, Sample, SessionShare,
    Snapshot, Ticket, UnixMillis, UnownedShare, Usage, WaitState, Waiter, Workload, WorkloadKind,
    Worktree,
};
use hogtop::queue::{Kept, Line, Reading};
use hogtop::view::model::{Inputs, Sort, StackCpu, View, build};

pub const NOW: UnixMillis = UnixMillis(1_800_000_000_000);
pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;

pub fn worktree(path: &str) -> Option<Worktree> {
    Some(Worktree {
        root: PathBuf::from(path),
    })
}

pub fn session(pid: u32, kind: AgentKind) -> AgentSession {
    AgentSession {
        pid: Pid(pid),
        started_at: UnixMillis(NOW.0 - 3_600_000),
        kind,
    }
}

pub fn sample(cpu_percent: f32, resident: u64, processes: u32) -> Sample {
    Sample {
        at: NOW,
        cpu_percent,
        resident: Bytes(resident),
        processes,
    }
}

fn pids(first: u32, count: u32) -> Vec<Member> {
    (first..first + count)
        .map(|pid| Member::Process(Pid(pid)))
        .collect()
}

pub fn share(session: AgentSession, path: &str, sample: Sample, first_pid: u32) -> SessionShare {
    SessionShare {
        session,
        worktree: worktree(path),
        members: pids(first_pid, sample.processes),
        sample,
    }
}

pub fn command(
    agent: Option<AgentSession>,
    path: &str,
    label: &str,
    via: Option<u32>,
    age_ms: u64,
    sample: Sample,
    first_pid: u32,
) -> Workload {
    Workload {
        owner: Owner {
            agent,
            worktree: worktree(path),
        },
        kind: WorkloadKind::Command {
            label: label.into(),
            via: via.map(Pid),
        },
        since: UnixMillis(NOW.0 - age_ms),
        members: pids(first_pid, sample.processes),
        sample,
    }
}

pub fn stack(project: &str, path: &str, age_ms: u64, sample: Sample) -> Workload {
    Workload {
        owner: Owner {
            agent: None,
            worktree: worktree(path),
        },
        kind: WorkloadKind::Compose(ComposeProject(project.into())),
        since: UnixMillis(NOW.0 - age_ms),
        members: vec![Member::Container(ContainerId(format!(
            "{project}-0123456789abcdef"
        )))],
        sample,
    }
}

pub const APP_A: &str = "/home/dev/work/app-a";
pub const APP_B: &str = "/home/dev/work/app-b";
pub const APP_C: &str = "/home/dev/work/app-c";
pub const OTHER_APP_A: &str = "/home/dev/other/app-a";

/// Eight cores, so the default budget is 2 points.
///
/// - claude 100 in app-a: vitest with 10 processes that skipped the queue,
///   tsc with 2 processes that skipped it, and 5 other processes.
/// - codex 200 in app-b: cargo with 2 processes under hogtop 900.
/// - claude 300 in other/app-a and opencode 400 in app-c: quiet.
/// - claude 500 in app-c: under 1% but its pytest skipped the queue.
/// - you: playwright with 3 processes in app-a, the most memory.
/// - Compose stacks `demo` (idle, up 21 h) and `demo-db` (busy).
pub fn snapshot() -> Snapshot {
    let claude = session(100, AgentKind::Claude);
    let codex = session(200, AgentKind::Codex);
    let quiet_claude = session(300, AgentKind::Claude);
    let quiet_opencode = session(400, AgentKind::Opencode);
    let low_claude = session(500, AgentKind::Claude);
    Snapshot {
        at: NOW,
        machine: Machine {
            cores: Cores {
                performance: 8,
                efficiency: 0,
            },
            cpu_percent: 42.0,
            memory: Usage {
                used: Bytes(12 * GIB),
                total: Bytes(16 * GIB),
            },
            swap: Usage {
                used: Bytes(GIB),
                total: Bytes(4 * GIB),
            },
        },
        docker: DockerReach::Reached {
            socket: PathBuf::from("/var/run/docker.sock"),
            vm: DockerVm {
                cpus: 8,
                memory: Bytes(8 * GIB),
            },
        },
        workloads: vec![
            command(
                Some(claude.clone()),
                APP_A,
                "vitest",
                None,
                240_000,
                sample(300.0, 2 * GIB, 10),
                110,
            ),
            command(
                Some(claude.clone()),
                APP_A,
                "tsc",
                None,
                30_000,
                sample(20.0, 3 * GIB, 2),
                130,
            ),
            command(
                Some(codex.clone()),
                APP_B,
                "cargo",
                Some(900),
                12_000,
                sample(8.0, 77 * MIB, 2),
                210,
            ),
            command(
                Some(low_claude.clone()),
                APP_C,
                "pytest",
                None,
                5_000,
                sample(0.3, 50 * MIB, 1),
                510,
            ),
            command(
                None,
                APP_A,
                "playwright",
                None,
                60_000,
                sample(40.0, 6 * GIB, 3),
                610,
            ),
            stack("demo", APP_A, 21 * 3_600_000, sample(0.4, 39 * MIB, 4)),
            stack("demo-db", APP_B, 3_600_000, sample(30.0, 300 * MIB, 6)),
        ],
        sessions: vec![
            share(claude, APP_A, sample(50.0, 200 * MIB, 5), 100),
            share(codex, APP_B, sample(5.0, 100 * MIB, 2), 200),
            share(quiet_claude, OTHER_APP_A, sample(0.5, 300 * MIB, 3), 300),
            share(quiet_opencode, APP_C, sample(0.2, 100 * MIB, 2), 400),
            share(low_claude, APP_C, sample(0.1, 80 * MIB, 1), 500),
        ],
        unowned: UnownedShare {
            members: pids(1000, 600),
            sample: sample(100.0, 4 * GIB, 600),
        },
    }
}

pub fn owner(agent: Option<AgentSession>, path: &str) -> Owner {
    Owner {
        agent,
        worktree: worktree(path),
    }
}

pub fn holder(ticket: u64, pid: u32, owner: Owner, label: &str, points: u32) -> Holder {
    Holder {
        ticket: Ticket(ticket),
        pool: Pool("default".into()),
        points: BudgetPoints(points),
        budget: BudgetPoints(2),
        pid: Pid(pid),
        owner,
        label: Label::Command(label.into()),
        since: UnixMillis(NOW.0 - 12_000),
        liveness: Liveness::Lock,
    }
}

pub fn waiter(ticket: u64, owner: Owner, command: &str, state: WaitState) -> Waiter {
    Waiter {
        ticket: Ticket(ticket),
        pool: Pool("default".into()),
        points: BudgetPoints(1),
        budget: BudgetPoints(2),
        owner,
        cwd: PathBuf::from(APP_B),
        command: command.split(' ').map(str::to_owned).collect(),
        since: UnixMillis(NOW.0 - 8_000),
        state,
    }
}

/// codex's cargo holds a point. Agents wait with tickets 3 and 4, the person
/// with ticket 5, and the person's ticket 2, from other/app-a, keeps its
/// place for 5 minutes.
pub fn line() -> Line {
    let agent = || owner(Some(session(200, AgentKind::Codex)), APP_B);
    let person = || owner(None, APP_C);
    Line {
        holders: vec![holder(7, 900, agent(), "cargo", 1)],
        waiting: vec![
            waiter(3, agent(), "pnpm test", WaitState::Waiting),
            waiter(5, person(), "pnpm build", WaitState::Waiting),
            waiter(4, agent(), "cargo build", WaitState::Waiting),
        ],
        kept: vec![Kept {
            waiter: waiter(
                2,
                owner(None, OTHER_APP_A),
                "make",
                WaitState::Kept {
                    until: UnixMillis(NOW.0 + 300_000),
                },
            ),
            until: UnixMillis(NOW.0 + 300_000),
        }],
    }
}

pub fn view_of(snapshot: &Snapshot, line: Line, sort: Sort) -> View {
    let mut stack_cpu = StackCpu::default();
    stack_cpu.record(snapshot);
    build(&Inputs {
        snapshot,
        queue: &Ok(Reading::Line(line)),
        load_1m: 12.5,
        budget: 2,
        sort,
        stack_cpu: &stack_cpu,
    })
}

pub fn view(sort: Sort) -> View {
    view_of(&snapshot(), line(), sort)
}
