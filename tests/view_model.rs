mod view_support;

use hogtop::model::{AgentKind, Bytes, Pid, Ticket, UnixMillis, WorkloadKind};
use hogtop::queue::{Line, Reading};
use hogtop::view::model::{
    Holding, Inputs, Note, QueueState, QueueSummary, Sort, StackCpu, View, Who, build,
};
use view_support::*;

fn group_names(view: &View) -> Vec<String> {
    view.groups
        .iter()
        .map(|group| match &group.who {
            Who::Agent(session) => format!("{:?} {}", session.kind, session.pid.0),
            Who::You => "you".into(),
        })
        .collect()
}

fn agent_group(view: &View, pid: u32) -> &hogtop::view::model::Group {
    view.groups
        .iter()
        .find(|group| matches!(&group.who, Who::Agent(session) if session.pid == Pid(pid)))
        .unwrap_or_else(|| panic!("no session {pid} in {:?}", group_names(view)))
}

#[test]
fn a_session_row_carries_its_workloads_and_its_other_processes() {
    let view = view(Sort::Cpu);
    let claude = agent_group(&view, 100);
    assert_eq!(claude.totals.cpu_percent, 50.0 + 300.0 + 20.0);
    assert_eq!(claude.totals.resident, Bytes(200 * MIB + 2 * GIB + 3 * GIB));
    assert_eq!(claude.totals.processes, 5 + 10 + 2);
    let other = claude.other.as_ref().expect("an other processes row");
    assert_eq!(other.totals.processes, 5);
    assert_eq!(other.totals.cpu_percent, 50.0);
}

#[test]
fn sessions_and_their_workloads_sort_by_cpu_or_by_memory() {
    let by_cpu = view(Sort::Cpu);
    assert_eq!(group_names(&by_cpu), ["Claude 100", "you", "Codex 200"]);
    let labels = |view: &View| -> Vec<String> {
        agent_group(view, 100)
            .workloads
            .iter()
            .map(|work| work.label.clone())
            .collect()
    };
    assert_eq!(labels(&by_cpu), ["vitest", "tsc"]);
    assert_eq!(by_cpu.stacks[0].project.0, "demo-db");

    let by_memory = view(Sort::Memory);
    assert_eq!(group_names(&by_memory), ["you", "Claude 100", "Codex 200"]);
    assert_eq!(labels(&by_memory), ["tsc", "vitest"]);
}

#[test]
fn sessions_under_one_percent_fold_into_the_quiet_row_whatever_their_notes() {
    let view = view(Sort::Cpu);
    let quiet = view.quiet.expect("a quiet row");
    assert_eq!(quiet.sessions, 3);
    assert!((quiet.totals.cpu_percent - 1.1).abs() < 1e-4);
    assert_eq!(quiet.totals.resident, Bytes(530 * MIB));
    assert_eq!(quiet.totals.processes, 7);
    let shown = group_names(&view);
    for name in ["Claude 300", "Opencode 400", "Claude 500"] {
        assert!(!shown.contains(&name.into()), "{shown:?}");
    }
    // Claude 500's pytest skipped the queue, and that note no longer keeps it out.
}

#[test]
fn the_you_group_folds_into_the_quiet_row_when_its_workloads_are_idle() {
    let mut snapshot = snapshot();
    for workload in &mut snapshot.workloads {
        if workload.owner.agent.is_none() && matches!(&workload.kind, WorkloadKind::Command { .. })
        {
            workload.sample.cpu_percent = 0.2;
        }
    }
    let view = view_of(&snapshot, line(), Sort::Cpu);
    assert!(!group_names(&view).contains(&"you".into()));
    let quiet = view.quiet.expect("a quiet row");
    assert_eq!(quiet.sessions, 4);
    assert!((quiet.totals.cpu_percent - 1.3).abs() < 1e-4);
}

#[test]
fn a_session_at_one_percent_is_not_quiet() {
    let mut snapshot = snapshot();
    let quiet = snapshot
        .sessions
        .iter_mut()
        .find(|share| share.session.pid == Pid(300))
        .unwrap();
    quiet.sample.cpu_percent = 1.0;
    let view = view_of(&snapshot, line(), Sort::Cpu);
    assert_eq!(view.quiet.unwrap().sessions, 2);
    assert!(group_names(&view).contains(&"Claude 300".into()));
}

#[test]
fn a_command_that_skipped_the_queue_says_so_and_a_queued_one_shows_its_holder() {
    let view = view(Sort::Cpu);
    let vitest = &agent_group(&view, 100).workloads[0];
    assert_eq!(vitest.notes[0], Note::SkippedQueue);
    assert_eq!(vitest.holder, None);
    let cargo = &agent_group(&view, 200).workloads[0];
    assert_eq!(cargo.notes, [Note::Queued]);
    assert_eq!(
        cargo.holder,
        Some(Holding {
            ticket: Ticket(7),
            points: 1,
            since: UnixMillis(NOW.0 - 12_000),
        })
    );
}

#[test]
fn a_command_under_a_hogtop_call_that_holds_no_slot_is_queued_without_a_holder() {
    let mut line = line();
    line.holders.clear();
    let view = view_of(&snapshot(), line, Sort::Cpu);
    let cargo = &agent_group(&view, 200).workloads[0];
    assert_eq!(cargo.notes, [Note::Queued]);
    assert_eq!(cargo.holder, None);
}

#[test]
fn a_command_with_more_workers_than_half_the_cores_names_them() {
    let view = view(Sort::Cpu);
    let claude = agent_group(&view, 100);
    // Eight cores: a note comes above 4 workers.
    assert_eq!(
        claude.workloads[0].notes,
        [Note::SkippedQueue, Note::Workers(9)]
    );
    // tsc has 2 processes: one worker, not above 4.
    assert_eq!(claude.workloads[1].notes, [Note::SkippedQueue]);
    let you = view
        .groups
        .iter()
        .find(|group| group.who == Who::You)
        .unwrap();
    assert_eq!(you.workloads[0].notes, [Note::SkippedQueue]);
}

#[test]
fn the_workers_note_starts_one_worker_above_half_the_cores() {
    let notes_at = |processes| {
        let mut snapshot = snapshot();
        for workload in &mut snapshot.workloads {
            if let WorkloadKind::Command { label, .. } = &workload.kind
                && label == "playwright"
            {
                workload.sample.processes = processes;
            }
        }
        let view = view_of(&snapshot, line(), Sort::Cpu);
        view.groups
            .iter()
            .find(|group| group.who == Who::You)
            .unwrap()
            .workloads[0]
            .notes
            .clone()
    };
    // Five processes are four workers, which is half of eight cores.
    assert_eq!(notes_at(5), [Note::SkippedQueue]);
    assert_eq!(notes_at(6), [Note::SkippedQueue, Note::Workers(5)]);
}

#[test]
fn a_stack_under_one_percent_is_idle_and_says_how_long_it_has_been_up() {
    let view = view(Sort::Cpu);
    let demo = view
        .stacks
        .iter()
        .find(|stack| stack.project.0 == "demo")
        .unwrap();
    assert_eq!(
        demo.notes,
        [Note::Idle {
            up_ms: 21 * 3_600_000
        }]
    );
    assert_eq!(demo.notes[0].text(), "idle, up 21h");
    let busy = view
        .stacks
        .iter()
        .find(|stack| stack.project.0 == "demo-db")
        .unwrap();
    assert!(busy.notes.is_empty());
}

fn with_demo_cpu(cpu_percent: f32) -> hogtop::model::Snapshot {
    let mut snapshot = snapshot();
    for workload in &mut snapshot.workloads {
        if matches!(&workload.kind, WorkloadKind::Compose(project) if project.0 == "demo") {
            workload.sample.cpu_percent = cpu_percent;
        }
    }
    snapshot
}

fn demo_notes(snapshot: &hogtop::model::Snapshot, stack_cpu: &StackCpu) -> Vec<Note> {
    let view = build(&Inputs {
        snapshot,
        queue: &Ok(Reading::Line(Line::default())),
        now: NOW,
        load_1m: 1.0,
        budget: 2,
        sort: Sort::Cpu,
        stack_cpu,
    });
    view.stacks
        .into_iter()
        .find(|stack| stack.project.0 == "demo")
        .unwrap()
        .notes
}

#[test]
fn the_live_view_judges_a_stack_idle_by_its_average_over_the_ticks_seen() {
    let mut stack_cpu = StackCpu::default();
    stack_cpu.record(&with_demo_cpu(0.2));
    let busy_now = with_demo_cpu(1.5);
    stack_cpu.record(&busy_now);
    assert!(matches!(
        demo_notes(&busy_now, &stack_cpu)[..],
        [Note::Idle { .. }]
    ));

    stack_cpu.record(&with_demo_cpu(3.0));
    assert!(demo_notes(&busy_now, &stack_cpu).is_empty());

    let mut one_tick = StackCpu::default();
    one_tick.record(&with_demo_cpu(1.0));
    assert!(demo_notes(&with_demo_cpu(1.0), &one_tick).is_empty());
}

#[test]
fn a_stack_that_restarted_starts_a_new_average() {
    let mut stack_cpu = StackCpu::default();
    stack_cpu.record(&with_demo_cpu(50.0));
    let mut restarted = with_demo_cpu(0.1);
    for workload in &mut restarted.workloads {
        if matches!(&workload.kind, WorkloadKind::Compose(project) if project.0 == "demo") {
            workload.since = NOW;
        }
    }
    stack_cpu.record(&restarted);
    assert!(matches!(
        demo_notes(&restarted, &stack_cpu)[..],
        [Note::Idle { .. }]
    ));
}

#[test]
fn the_persons_heavy_work_is_a_group_named_you_and_the_rest_stays_unowned() {
    let view = view(Sort::Cpu);
    let you = view
        .groups
        .iter()
        .find(|group| group.who == Who::You)
        .unwrap();
    assert_eq!(you.workloads.len(), 1);
    assert_eq!(you.workloads[0].label, "playwright");
    assert_eq!(you.other, None);
    assert_eq!(you.totals.cpu_percent, 40.0);
    assert_eq!(view.unowned.processes, 600);
    assert_eq!(view.unowned.cpu_percent, 100.0);
}

#[test]
fn the_header_takes_the_machines_cpu_and_counts_the_containers() {
    let view = view(Sort::Cpu);
    // The rows hold 554.5% of one core, and the machine says 42%.
    assert_eq!(view.header.cpu_percent, 42.0);
    assert!(matches!(
        view.header.docker,
        hogtop::view::model::Docker::Reached {
            engine: "Docker",
            containers: 2,
            ..
        }
    ));
    assert_eq!(
        view.header.queue,
        QueueSummary::Read {
            used: 1,
            budget: 2,
            waiting: 3
        }
    );
}

#[test]
fn the_queue_lists_holders_then_the_person_then_agents_by_ticket_then_kept_places() {
    let view = view(Sort::Cpu);
    let rows: Vec<(QueueState, u64, Option<AgentKind>)> = view
        .queue
        .iter()
        .map(|row| (row.state, row.ticket.0, row.agent))
        .collect();
    let codex = Some(AgentKind::Codex);
    assert_eq!(
        rows,
        [
            (QueueState::Running, 7, codex),
            (QueueState::Next, 5, None),
            (QueueState::Waiting, 3, codex),
            (QueueState::Waiting, 4, codex),
            (
                QueueState::Kept {
                    until: UnixMillis(NOW.0 + 300_000)
                },
                2,
                None
            ),
        ]
    );
    assert_eq!(view.queue[1].command, "pnpm build");
    assert_eq!(view.queue[0].elapsed_ms, 12_000);
}

#[test]
fn an_empty_queue_has_no_rows() {
    let view = view_of(&snapshot(), Line::default(), Sort::Cpu);
    assert!(view.queue.is_empty());
}

#[test]
fn a_busy_queue_has_no_rows_and_the_header_says_busy() {
    let view = build(&Inputs {
        snapshot: &snapshot(),
        queue: &Ok(Reading::Busy),
        now: NOW,
        load_1m: 1.0,
        budget: 2,
        sort: Sort::Cpu,
        stack_cpu: &StackCpu::default(),
    });
    assert!(view.queue.is_empty());
    assert_eq!(view.header.queue, QueueSummary::Busy);
    assert!(
        view.groups
            .iter()
            .all(|group| group.workloads.iter().all(|work| work.holder.is_none()))
    );
}

#[test]
fn json_keeps_control_characters_in_names_and_paths_raw() {
    let mut snapshot = snapshot();
    let hostile = "/home/dev/work/app\t\u{1b}[31mred";
    snapshot.sessions[0].worktree = Some(hogtop::model::Worktree {
        root: hostile.into(),
    });
    let view = view_of(&snapshot, line(), Sort::Cpu);
    let document = hogtop::view::json::document(&view);
    let parsed: serde_json::Value = serde_json::from_str(&document).expect("valid JSON");
    assert_eq!(parsed["sessions"][0]["worktree"], hostile);
    assert!(!document.contains('\t'), "{document}");
    assert!(!document.contains('\u{1b}'), "{document}");
}

#[test]
fn two_worktrees_with_one_folder_name_show_their_parent_folder() {
    let view = view(Sort::Cpu);
    let claude = agent_group(&view, 100);
    assert_eq!(view.worktree_name(claude.worktree.as_ref()), "work/app-a");
    assert_eq!(
        view.worktree_name(view.queue[4].worktree.as_ref()),
        "other/app-a"
    );
    assert_eq!(
        view.worktree_name(agent_group(&view, 200).worktree.as_ref()),
        "app-b"
    );
}
