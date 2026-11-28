mod view_support;

use hogtop::model::{
    AgentKind, ComposeProject, Pid, UnixMillis, WaitState, WorkloadKind, Worktree,
};
use hogtop::queue::{Kept, Line};
use hogtop::view::model::{Inputs, Sort, StackCpu, build};
use hogtop::view::plain;
use hogtop::view::text::screen;
use unicode_width::UnicodeWidthStr;
use view_support::*;

fn text(width: usize) -> Vec<String> {
    let shown = screen(&view(Sort::Cpu), width);
    plain(&shown, false).lines().map(str::to_owned).collect()
}

fn heading(lines: &[String]) -> &str {
    lines
        .iter()
        .find(|line| line.starts_with("SESSION / WORK"))
        .expect("a table heading")
}

#[test]
fn at_100_columns_every_column_shows_and_no_line_is_longer() {
    let lines = text(100);
    let heading = heading(&lines);
    for column in ["CPU", "MEM", "AGE", "NOTE"] {
        assert!(heading.contains(column), "{heading}");
    }
    for line in &lines {
        assert!(line.width() <= 100, "{} columns: {line}", line.width());
    }
    assert_eq!(
        lines[0],
        "hogtop · 8 cores · load 12 · CPU 42% · mem 12.0/16G · swap 1.0/4.0G"
    );
    assert_eq!(
        lines[1],
        "docker: Docker, 2 containers · queue: 1/2 points, 3 waiting"
    );
    let vitest = lines
        .iter()
        .find(|line| line.contains("vitest (10)"))
        .unwrap();
    assert!(vitest.contains("300%") && vitest.contains("2.0G") && vitest.contains(" 4m "));
}

#[test]
fn below_80_columns_age_goes_first_then_mem() {
    let at_75 = text(75);
    let heading_75 = heading(&at_75);
    assert!(
        heading_75.contains("MEM") && !heading_75.contains("AGE"),
        "{heading_75}"
    );

    let lines = text(60);
    let heading = heading(&lines);
    assert!(
        heading.contains("CPU") && heading.contains("NOTE"),
        "{heading}"
    );
    assert!(
        !heading.contains("MEM") && !heading.contains("AGE"),
        "{heading}"
    );
    for line in &lines {
        assert!(line.width() <= 60, "{} columns: {line}", line.width());
    }
    let vitest = lines
        .iter()
        .find(|line| line.contains("vitest (10)"))
        .unwrap();
    assert!(
        vitest.contains("300%") && vitest.contains("skipped queue"),
        "{vitest}"
    );
    assert!(
        !vitest.contains("2.0G") && !vitest.contains(" 4m"),
        "{vitest}"
    );
}

#[test]
fn a_long_name_is_cut_with_an_ellipsis_and_never_wraps() {
    let mut snapshot = snapshot();
    let long = format!("/home/dev/work/{}", "a-very-long-worktree-name-".repeat(4));
    snapshot.sessions[0].worktree = Some(Worktree {
        root: long.clone().into(),
    });
    for workload in &mut snapshot.workloads {
        if let hogtop::model::WorkloadKind::Compose(project) = &mut workload.kind {
            *project = ComposeProject(format!("{}-{}", project.0, "x".repeat(80)));
        }
    }
    let view = view_of(&snapshot, line(), Sort::Cpu);
    for width in [100, 60] {
        let shown = screen(&view, width);
        let session = shown
            .lines
            .iter()
            .map(|line| line.text())
            .find(|line| line.starts_with("claude 100"))
            .unwrap();
        assert!(session.contains('…'), "{session}");
        assert!(
            session.contains("300%") || session.contains("370%"),
            "{session}"
        );
        for line in plain(&shown, false).lines() {
            assert!(line.width() <= width, "{} columns: {line}", line.width());
        }
        assert_eq!(
            shown.lines.len(),
            screen(&view_support::view(Sort::Cpu), width).lines.len(),
            "a long name added a line"
        );
    }
}

#[test]
fn notes_stack_on_their_own_lines_under_the_note_column() {
    let lines = text(100);
    let at = lines
        .iter()
        .position(|line| line.contains("vitest (10)"))
        .unwrap();
    assert!(lines[at].ends_with("skipped queue"), "{}", lines[at]);
    let next = &lines[at + 1];
    assert_eq!(next.trim(), "9 workers");
    assert_eq!(
        next.find("9 workers"),
        lines[at].find("skipped queue"),
        "the second note sits under the first"
    );
}

#[test]
fn groups_come_in_order_and_unowned_is_the_last_row_of_the_table() {
    let lines = text(100);
    let starts = |prefix: &str| {
        lines
            .iter()
            .position(|line| line.starts_with(prefix))
            .unwrap_or_else(|| panic!("no line starts with {prefix:?}:\n{}", lines.join("\n")))
    };
    let order = [
        starts("claude 100  work/app-a"),
        starts("you"),
        starts("codex 200  app-b"),
        starts("compose stacks"),
        starts("+3 quiet sessions"),
        starts("unowned (600 processes)"),
        starts("QUEUE"),
    ];
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
    let unowned = starts("unowned");
    assert_eq!(lines[unowned + 1], "", "unowned ends the table");
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("  demo · work/app-a"))
    );
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("  playwright (3) · work/app-a"))
    );
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("  other processes (5)"))
    );
}

#[test]
fn the_queue_panel_shows_state_class_worktree_command_points_and_time() {
    let lines = text(100);
    let at = lines
        .iter()
        .position(|line| line.starts_with("QUEUE"))
        .unwrap();
    let rows: Vec<Vec<&str>> = lines[at + 1..]
        .iter()
        .map(|line| line.split_whitespace().collect())
        .collect();
    assert_eq!(rows[0], ["running", "codex", "app-b", "cargo", "1", "12s"]);
    assert_eq!(
        rows[1],
        ["next", "you", "app-c", "pnpm", "build", "1", "8s"]
    );
    assert_eq!(
        rows[2],
        ["waiting", "codex", "app-b", "pnpm", "test", "1", "8s"]
    );
    assert_eq!(
        rows[4],
        ["kept", "you", "other/app-a", "make", "1", "5m", "left"]
    );
}

#[test]
fn a_kept_place_in_its_last_minute_shows_the_whole_time() {
    let line = Line {
        kept: vec![Kept {
            waiter: waiter(
                2,
                owner(None, OTHER_APP_A),
                "make",
                WaitState::Kept {
                    until: UnixMillis(NOW.0 + 30_000),
                },
            ),
            until: UnixMillis(NOW.0 + 30_000),
        }],
        ..Line::default()
    };
    let text = plain(&screen(&view_of(&snapshot(), line, Sort::Cpu), 100), false);
    let kept = text.lines().find(|line| line.starts_with("kept")).unwrap();
    assert!(kept.ends_with("30s left"), "{kept}");
    assert!(!kept.contains('…'), "{kept}");
}

#[test]
fn the_queue_panel_is_hidden_when_nothing_is_held_waiting_or_kept() {
    let shown = screen(
        &view_of(&snapshot(), hogtop::queue::Line::default(), Sort::Cpu),
        100,
    );
    let text = plain(&shown, false);
    assert!(!text.contains("QUEUE"), "{text}");
    assert!(text.contains("queue: 0/2 points, 0 waiting"), "{text}");
}

#[test]
fn only_notes_are_coloured_red_for_skipped_queue_and_yellow_for_idle_and_workers() {
    let coloured = plain(&screen(&view(Sort::Cpu), 100), true);
    assert!(coloured.contains("\x1b[31mskipped queue\x1b[0m"));
    assert!(coloured.contains("\x1b[33m9 workers\x1b[0m"));
    assert!(coloured.contains("\x1b[33midle, up 21h\x1b[0m"));
    assert!(!coloured.contains("\x1b[31mqueued") && !coloured.contains("\x1b[33mqueued"));
    let escapes = coloured.matches('\x1b').count();
    let notes = ["skipped queue", "9 workers", "idle, up 21h"]
        .iter()
        .map(|note| coloured.matches(note).count())
        .sum::<usize>();
    assert_eq!(escapes, 2 * notes, "something besides a note is coloured");

    let bare = plain(&screen(&view(Sort::Cpu), 100), false);
    assert!(!bare.contains('\x1b'));
}

#[test]
fn a_session_with_no_workloads_shows_no_other_processes_row() {
    let mut snapshot = snapshot();
    snapshot
        .workloads
        .retain(|workload| workload.owner.agent.is_none());
    let text = plain(&screen(&view_of(&snapshot, line(), Sort::Cpu), 100), false);
    assert!(!text.contains("other processes"), "{text}");
    let codex = text
        .lines()
        .find(|line| line.starts_with("codex 200"))
        .unwrap();
    assert!(codex.contains("5%") && codex.contains("100M"), "{codex}");
}

#[test]
fn control_characters_in_names_and_paths_become_a_placeholder() {
    let mut snapshot = snapshot();
    let root = Worktree {
        root: "/home/dev/work/app\u{1b}[31m\tred\u{7}".into(),
    };
    snapshot.sessions[0].worktree = Some(root.clone());
    for workload in &mut snapshot.workloads {
        if workload.owner.agent.as_ref().map(|agent| agent.pid) == Some(Pid(100)) {
            workload.owner.worktree = Some(root.clone());
            if let WorkloadKind::Command { label, .. } = &mut workload.kind {
                label.push('\t');
                label.push('\u{1b}');
            }
        }
    }
    let text = plain(&screen(&view_of(&snapshot, line(), Sort::Cpu), 100), false);
    assert!(
        !text.lines().any(|line| line.chars().any(char::is_control)),
        "{text:?}"
    );
    assert!(text.contains('�'), "{text}");
    for line in text.lines() {
        assert!(line.width() <= 100, "{}: {line:?}", line.width());
    }
}

#[test]
fn a_session_with_no_worktree_shows_a_dash() {
    let mut snapshot = snapshot();
    snapshot.sessions[1].worktree = None;
    for workload in &mut snapshot.workloads {
        if workload.owner.agent.as_ref().map(|agent| agent.pid) == Some(Pid(200)) {
            workload.owner.worktree = None;
        }
    }
    assert_eq!(snapshot.sessions[1].session.kind, AgentKind::Codex);
    let lines: Vec<String> = plain(&screen(&view_of(&snapshot, line(), Sort::Cpu), 100), false)
        .lines()
        .map(str::to_owned)
        .collect();
    assert!(
        lines.iter().any(|line| line.starts_with("codex 200  -")),
        "{lines:?}"
    );
}

#[test]
fn a_queue_reason_shows_control_characters_as_a_placeholder() {
    let snapshot = snapshot();
    let mut stack_cpu = StackCpu::default();
    stack_cpu.record(&snapshot);
    let view = build(&Inputs {
        snapshot: &snapshot,
        queue: &Err("/home/dev/hogtop\u{1b}[31m".to_owned()),
        load_1m: 0.0,
        budget: 2,
        sort: Sort::Cpu,
        stack_cpu: &stack_cpu,
    });
    let text = plain(&screen(&view, 100), false);
    assert!(text.contains("queue: not read ("), "{text}");
    assert!(
        !text.lines().any(|line| line.chars().any(char::is_control)),
        "{text:?}"
    );
    assert!(text.contains('�'), "{text}");
}
