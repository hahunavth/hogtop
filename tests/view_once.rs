mod queue_support;

use std::process::Output;

use queue_support::{TestQueue, finish, output, send, stderr, stdout};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

fn once(queue: &TestQueue, args: &[&str]) -> Output {
    let printed = output(&mut queue.hogtop(args));
    assert_eq!(
        printed.status.code(),
        Some(0),
        "{args:?}: {}",
        stderr(&printed)
    );
    printed
}

fn json(queue: &TestQueue) -> Value {
    let printed = once(queue, &["--once", "--json"]);
    serde_json::from_str(&stdout(&printed)).expect("--once --json prints JSON")
}

#[test]
fn once_prints_the_screen_as_plain_text_100_columns_wide_when_piped() {
    let queue = TestQueue::new(2);
    let text = stdout(&once(&queue, &["--once"]));
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with("hogtop · "), "{text}");
    assert!(lines[1].starts_with("docker: "), "{text}");
    assert!(
        lines.iter().any(|line| line.starts_with("SESSION / WORK")),
        "{text}"
    );
    assert!(
        lines.iter().any(|line| line.starts_with("unowned (")),
        "{text}"
    );
    for line in &lines {
        assert!(line.width() <= 100, "{} columns: {line}", line.width());
    }
    assert!(!text.contains('\x1b'), "colour in piped output");
    assert!(
        !text.contains("q quit"),
        "the key line belongs to the live view"
    );
}

#[test]
fn once_json_is_version_1_with_raw_numbers() {
    let queue = TestQueue::new(2);
    let document = json(&queue);
    assert_eq!(document["version"], 1);
    assert!(document["machine"]["cores"].as_u64().unwrap() > 0);
    assert!(document["machine"]["memory_total_bytes"].as_u64().unwrap() > 0);
    assert!(document["machine"]["cpu_percent_of_machine"].is_number());
    assert!(document["sessions"].is_array());
    assert!(document["stacks"].is_array());
    assert!(document["unowned"]["processes"].as_u64().unwrap() > 0);
    assert!(document["quiet"]["sessions"].is_u64());
    assert_eq!(document["queue"]["read"], true);
    assert_eq!(document["queue"]["budget_points"], 2);
    assert!(document["docker"]["reached"].is_boolean());
}

#[test]
fn once_prints_a_complete_sample_when_the_docker_socket_is_missing() {
    let queue = TestQueue::new(2);
    let missing = queue.file("missing.sock");
    for args in [&["--once"][..], &["--once", "--json"]] {
        let printed = output(
            queue
                .hogtop(args)
                .env("DOCKER_HOST", format!("unix://{}", missing.display()))
                .env("DOCKER_CONFIG", queue.file("docker-config"))
                .env("HOME", queue.file("")),
        );
        assert_eq!(printed.status.code(), Some(0), "{}", stderr(&printed));
        let out = stdout(&printed);
        if args.contains(&"--json") {
            let document: Value = serde_json::from_str(&out).expect("a JSON document");
            assert!(document["docker"].is_object(), "{out}");
        } else {
            assert!(out.contains("SESSION / WORK"), "{out}");
            let mut lines = out.lines();
            assert!(lines.next().unwrap().starts_with("hogtop · "), "{out}");
            assert!(lines.next().unwrap().starts_with("docker: "), "{out}");
        }
    }
}

#[test]
fn a_held_queue_lock_leaves_the_view_running_and_says_busy() {
    let queue = TestQueue::new(1);
    assert_eq!(
        output(&mut queue.hogtop(&["--", "true"])).status.code(),
        Some(0)
    );
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(queue.home().join("state.lock"))
        .expect("state.lock");
    // SAFETY: flock only reads the descriptor.
    assert_eq!(
        unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&lock), libc::LOCK_EX) },
        0
    );

    let text = stdout(&once(&queue, &["--once"]));
    assert!(text.contains("queue: busy"), "{text}");
    let document = json(&queue);
    assert_eq!(document["queue"]["read"], false);
    assert_eq!(document["queue"]["busy"], true);
    assert!(document["queue"]["rows"].is_null());
}

#[test]
fn once_refuses_a_queue_folder_that_is_a_symbolic_link() {
    let queue = TestQueue::new(1);
    let target = queue.file("other-home");
    std::fs::create_dir_all(target.join("live")).unwrap();
    std::fs::write(target.join("state.lock"), "").unwrap();
    std::os::unix::fs::symlink(&target, queue.home()).unwrap();

    let text = stdout(&once(&queue, &["--once"]));
    assert!(text.contains("queue: not read"), "{text}");
    let document = json(&queue);
    let reason = document["queue"]["reason"].as_str().unwrap();
    assert!(reason.contains("symbolic link"), "{reason}");
}

#[test]
fn once_shows_the_queue_and_changes_no_file_in_it() {
    let queue = TestQueue::new(1);
    let mut holder = queue.blocker("a").spawn().expect("hogtop starts");
    queue.wait_for_file("a.started");
    let mut waiter = queue.blocker("b").spawn().expect("hogtop starts");
    queue.wait_for_waiters(1);

    let document = json(&queue);
    let rows = document["queue"]["rows"].as_array().unwrap();
    let states: Vec<&str> = rows
        .iter()
        .map(|row| row["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["running", "next"], "{rows:#?}");
    assert_eq!(rows[0]["command"], "sh");
    assert!(rows[1]["command"].as_str().unwrap().contains("b.started"));
    assert_eq!(document["queue"]["used_points"], 1);
    assert_eq!(document["queue"]["waiting"], 1);
    let text = stdout(&once(&queue, &["--once"]));
    assert!(text.lines().any(|line| line.starts_with("QUEUE")), "{text}");
    assert!(text.lines().any(|line| line.starts_with("next")), "{text}");

    // The waiter dies and leaves its record; the holder never runs a pass.
    send(&waiter, libc::SIGKILL);
    finish(&mut waiter);
    let live = queue.home().join("live");
    std::fs::write(live.join("51.json"), "{\"record\": \"hol").unwrap();
    std::fs::write(live.join("52.tmp"), "").unwrap();
    let files = || {
        let mut names: Vec<String> = std::fs::read_dir(&live)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    let before = files();
    assert_eq!(before.len(), 4, "{before:?}");

    let document = json(&queue);
    let rows = document["queue"]["rows"].as_array().unwrap();
    let states: Vec<&str> = rows
        .iter()
        .map(|row| row["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["running"], "a dead waiter shows: {rows:#?}");
    once(&queue, &["--once"]);
    assert_eq!(files(), before, "the view changed the queue folder");

    queue.release("a");
    assert_eq!(finish(&mut holder).code(), Some(0));
}

#[test]
fn once_on_a_queue_that_never_ran_creates_no_folder() {
    let queue = TestQueue::new(1);
    let document = json(&queue);
    assert_eq!(document["queue"]["rows"].as_array().unwrap().len(), 0);
    assert!(!queue.home().exists(), "the view created the queue folder");
}
