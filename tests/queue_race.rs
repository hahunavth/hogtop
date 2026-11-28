mod queue_support;

use std::process::Stdio;

use queue_support::{TestQueue, finish, read, status};

#[test]
fn fifty_jobs_on_a_budget_of_two_never_overlap_more_than_two() {
    let queue = TestQueue::new(2);
    let jobs: Vec<_> = (0..50)
        .map(|job| {
            queue
                .hogtop(&[
                    "--",
                    "sh",
                    "-c",
                    "echo \"start $1\" >> log; sleep 0.02; echo \"end $1\" >> log",
                    "job",
                    &job.to_string(),
                ])
                .stderr(Stdio::inherit())
                .spawn()
                .expect("hogtop starts")
        })
        .collect();
    for mut job in jobs {
        assert_eq!(finish(&mut job).code(), Some(0));
    }

    let log = read(&queue.file("log"));
    let (mut running, mut most) = (0, 0);
    for line in log.lines() {
        if line.starts_with("start ") {
            running += 1;
            most = most.max(running);
        } else {
            running -= 1;
        }
    }
    assert_eq!(
        log.lines().count(),
        100,
        "every job starts and ends:\n{log}"
    );
    assert!(most <= 2, "{most} jobs ran at once:\n{log}");
}

#[test]
fn a_killed_wrappers_command_keeps_the_slot_until_it_exits() {
    let queue = TestQueue::new(1);
    let mut wrapper = queue.blocker("a").spawn().expect("hogtop starts");
    queue.wait_for_file("a.started");
    wrapper.kill().expect("kill -9 the wrapper");
    finish(&mut wrapper);

    let blocked = status(&mut queue.hogtop(&["--max-wait", "1", "--", "touch", "b.ran"]));
    assert_eq!(
        blocked.code(),
        Some(75),
        "the orphaned command still holds the slot"
    );
    assert!(!queue.file("b.ran").exists());

    let mut waiting = queue
        .hogtop(&["--", "sh", "-c", "test -f a.ended && touch b.ran"])
        .spawn()
        .expect("hogtop starts");
    queue.release("a");
    assert_eq!(finish(&mut waiting).code(), Some(0));
    assert!(
        queue.file("b.ran").exists(),
        "b ran only after a's command ended"
    );
}

#[test]
fn a_nested_call_runs_at_once_on_a_full_budget() {
    let queue = TestQueue::new(2);
    let mut other = queue.blocker("other").spawn().expect("hogtop starts");
    queue.wait_for_file("other.started");

    let nested = status(&mut queue.hogtop(&[
        "--",
        env!("CARGO_BIN_EXE_hogtop"),
        "--max-wait",
        "0",
        "--",
        "true",
    ]));
    assert_eq!(nested.code(), Some(0));

    queue.release("other");
    assert_eq!(finish(&mut other).code(), Some(0));
}

#[test]
fn a_killed_waiter_at_the_head_stops_blocking_the_line() {
    let queue = TestQueue::new(1);
    let mut holder = queue.blocker("a").spawn().expect("hogtop starts");
    queue.wait_for_file("a.started");
    let mut head = queue
        .hogtop(&["--", "touch", "head.ran"])
        .spawn()
        .expect("hogtop starts");
    queue.wait_for_waiters(1);
    let mut next = queue
        .hogtop(&["--max-wait", "20", "--", "touch", "next.ran"])
        .spawn()
        .expect("hogtop starts");
    queue.wait_for_waiters(2);

    head.kill().expect("kill -9 the waiter at the head");
    finish(&mut head);
    queue.release("a");
    assert_eq!(finish(&mut next).code(), Some(0), "the next waiter ran");
    assert!(queue.file("next.ran").exists());
    assert!(!queue.file("head.ran").exists());
    assert_eq!(finish(&mut holder).code(), Some(0));
}

#[test]
fn a_caller_with_a_larger_budget_cannot_admit_past_the_smaller_live_one() {
    let queue = TestQueue::new(1);
    let mut holder = queue.blocker("a").spawn().expect("hogtop starts");
    queue.wait_for_file("a.started");

    let larger = status(
        queue
            .hogtop(&["--max-wait", "1", "--", "touch", "b.ran"])
            .env("HOGTOP_BUDGET", "8"),
    );
    assert_eq!(larger.code(), Some(75), "a second job ran on a budget of 1");
    assert!(!queue.file("b.ran").exists());

    queue.release("a");
    assert_eq!(finish(&mut holder).code(), Some(0));
}
