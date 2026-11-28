//! The details pane of the selected row.

use std::collections::HashSet;

use crate::model::{Member, Pid};
use crate::observe::Proc;

use super::model::{Group, IDLE_CPU_PERCENT, QUIET_CPU_PERCENT, QueueState, View, Who, Work, age};
use super::text::{RowKey, kind_name, visible};

/// How many processes the chain shows at most, from the workload up.
const CHAIN_LENGTH: usize = 12;

pub fn details(view: &View, key: &RowKey, processes: &dyn Fn(&[Pid]) -> Vec<Proc>) -> Vec<String> {
    let lines = match key {
        RowKey::Group(pid) => match group(view, *pid) {
            Some(group) => group_details(view, group, processes),
            None => Vec::new(),
        },
        RowKey::Work {
            group: pid,
            label,
            since,
        } => group(view, *pid)
            .and_then(|group| {
                let work = group
                    .workloads
                    .iter()
                    .find(|work| &work.label == label && work.since == *since)?;
                Some(work_details(view, group, work, processes))
            })
            .unwrap_or_default(),
        RowKey::Other(pid) => group(view, Some(*pid))
            .and_then(|group| group.other.as_ref())
            .map(|other| {
                vec![
                    "processes of the session in no heavy workload".into(),
                    field("pids", &pids(&other.members)),
                ]
            })
            .unwrap_or_default(),
        RowKey::Stack(project) => view
            .stacks
            .iter()
            .find(|stack| &stack.project == project)
            .map(|stack| {
                vec![
                    format!("compose project {}", stack.project.0),
                    field(
                        "worktree",
                        &stack
                            .worktree
                            .as_ref()
                            .map_or("-".into(), |worktree| worktree.root.display().to_string()),
                    ),
                    field("up", &age(stack.age_ms)),
                    field(
                        "idle",
                        &format!("when under {IDLE_CPU_PERCENT}% of one core"),
                    ),
                    field("containers", &containers(&stack.members)),
                ]
            })
            .unwrap_or_default(),
        RowKey::Quiet => vec![format!(
            "sessions, and the you group, under {QUIET_CPU_PERCENT}% of one core, with every workload under it"
        )],
        RowKey::Unowned => vec![
            "processes with no agent ancestor and in no heavy workload,".into(),
            "and containers of no Compose project".into(),
        ],
        RowKey::Queue(ticket) => view
            .queue
            .iter()
            .find(|row| row.ticket == *ticket)
            .map(|row| {
                let state = match row.state {
                    QueueState::Running => format!("running for {}", age(row.elapsed_ms)),
                    QueueState::Next => format!("next, waiting for {}", age(row.elapsed_ms)),
                    QueueState::Waiting => format!("waiting for {}", age(row.elapsed_ms)),
                    QueueState::Kept { until } => format!(
                        "place kept for {} more",
                        age(until.0.saturating_sub(view.at.0))
                    ),
                };
                let mut lines = vec![
                    field("ticket", &row.ticket.0.to_string()),
                    field("state", &state),
                    field("points", &row.points.to_string()),
                    field("command", &row.command),
                ];
                if let Some(cwd) = &row.cwd {
                    lines.push(field("cwd", &cwd.display().to_string()));
                }
                lines
            })
            .unwrap_or_default(),
    };
    lines.into_iter().map(|line| visible(&line)).collect()
}

fn group(view: &View, pid: Option<Pid>) -> Option<&Group> {
    view.groups.iter().find(|group| match &group.who {
        Who::Agent(session) => Some(session.pid) == pid,
        Who::You => pid.is_none(),
    })
}

fn group_details(
    view: &View,
    group: &Group,
    processes: &dyn Fn(&[Pid]) -> Vec<Proc>,
) -> Vec<String> {
    let Who::Agent(session) = &group.who else {
        return vec![format!(
            "heavy work with no agent ancestor: {} workload{}",
            group.workloads.len(),
            if group.workloads.len() == 1 { "" } else { "s" }
        )];
    };
    let mut lines = vec![format!(
        "{} session {} in {}",
        kind_name(session.kind),
        session.pid.0,
        view.worktree_name(group.worktree.as_ref())
    )];
    if let Some(agent) = processes(&[session.pid]).into_iter().next() {
        lines.extend(process_lines(&agent));
    }
    lines
}

fn work_details(
    view: &View,
    group: &Group,
    work: &Work,
    processes: &dyn Fn(&[Pid]) -> Vec<Proc>,
) -> Vec<String> {
    let mut lines = vec![format!(
        "{} with {} process{}, started {} ago in {}",
        work.label,
        work.totals.processes,
        if work.totals.processes == 1 { "" } else { "es" },
        age(work.age_ms),
        view.worktree_name(work.worktree.as_ref().or(group.worktree.as_ref())),
    )];
    let member_pids: Vec<Pid> = work
        .members
        .iter()
        .filter_map(|member| match member {
            Member::Process(pid) => Some(*pid),
            Member::Container(_) => None,
        })
        .collect();
    let members = processes(&member_pids);
    let inside: HashSet<Pid> = members.iter().map(|process| process.pid).collect();
    let root = members
        .iter()
        .filter(|process| {
            process
                .parent
                .is_none_or(|parent| !inside.contains(&parent))
        })
        .min_by_key(|process| process.started_at);
    if let Some(root) = root {
        let agent = match &group.who {
            Who::Agent(session) => Some(session.pid),
            Who::You => None,
        };
        lines.push(field("chain", &chain(root, agent, processes)));
        lines.extend(process_lines(root));
    }
    lines.push(field("pids", &pids(&work.members)));
    lines.push(field(
        "queue",
        &match (work.via, work.holder) {
            (None, _) => "skipped: no hogtop -- call above it".into(),
            (Some(via), Some(holder)) => format!(
                "ticket {}, {} point{}, held for {} by hogtop {}",
                holder.ticket.0,
                holder.points,
                if holder.points == 1 { "" } else { "s" },
                age(view.at.0.saturating_sub(holder.since.0)),
                via.0
            ),
            (Some(via), None) => format!("under hogtop {}, which holds no slot", via.0),
        },
    ));
    lines
}

/// From the agent down to the workload's root: `claude → zsh → pnpm → vitest`.
fn chain(root: &Proc, agent: Option<Pid>, processes: &dyn Fn(&[Pid]) -> Vec<Proc>) -> String {
    let mut names = vec![root.invoked_as().to_owned()];
    let mut current = root.clone();
    while names.len() < CHAIN_LENGTH && Some(current.pid) != agent {
        let Some(parent) = current.parent.filter(|parent| parent.0 > 1) else {
            break;
        };
        let Some(next) = processes(&[parent]).into_iter().next() else {
            break;
        };
        names.push(next.invoked_as().to_owned());
        current = next;
    }
    names.reverse();
    names.join(" → ")
}

fn process_lines(process: &Proc) -> Vec<String> {
    vec![
        field(
            "cwd",
            &process
                .cwd
                .as_ref()
                .map_or("-".into(), |cwd| cwd.display().to_string()),
        ),
        field("command", &process.argv.join(" ")),
    ]
}

fn field(name: &str, value: &str) -> String {
    format!("{name:<10} {value}")
}

fn pids(members: &[Member]) -> String {
    members
        .iter()
        .filter_map(|member| match member {
            Member::Process(pid) => Some(pid.0.to_string()),
            Member::Container(_) => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn containers(members: &[Member]) -> String {
    members
        .iter()
        .filter_map(|member| match member {
            Member::Container(id) => Some(id.0.chars().take(12).collect::<String>()),
            Member::Process(_) => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}
