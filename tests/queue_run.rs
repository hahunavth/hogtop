mod queue_support;

use std::os::unix::process::{CommandExt, ExitStatusExt};

use hogtop::model::{BudgetPoints, Holder, Pid, Ticket};
use hogtop::queue::Record;

use queue_support::{TestQueue, finish, output, read, send, status, stderr, stdout};

fn cores() -> u64 {
    std::thread::available_parallelism().unwrap().get() as u64
}

#[test]
fn max_wait_exits_75_and_a_later_call_keeps_its_place() {
    let queue = TestQueue::new(1);
    let mut holder = queue.blocker("a").spawn().expect("hogtop starts");
    queue.wait_for_file("a.started");

    let b = ["--max-wait", "0", "--", "sh", "-c", "echo b >> order"];
    let gave_up = output(&mut queue.hogtop(&b));
    assert_eq!(gave_up.status.code(), Some(75));
    let said = stderr(&gave_up);
    assert!(said.contains("keeps its place in line until"), "{said}");

    let mut c = queue
        .hogtop(&["--", "sh", "-c", "echo c >> order"])
        .spawn()
        .expect("hogtop starts");
    queue.wait_for_waiters(1);
    let mut b_again = queue
        .hogtop(&["--", "sh", "-c", "echo b >> order"])
        .spawn()
        .expect("hogtop starts");
    queue.wait_for_waiters(2);

    queue.release("a");
    for job in [&mut holder, &mut c, &mut b_again] {
        assert_eq!(finish(job).code(), Some(0));
    }
    assert_eq!(read(&queue.file("order")), "b\nc\n");
}

#[test]
fn a_max_wait_past_the_end_of_the_clock_waits_forever() {
    let queue = TestQueue::new(1);
    let ended = status(&mut queue.hogtop(&["--max-wait", &u64::MAX.to_string(), "--", "true"]));
    assert_eq!(ended.code(), Some(0));
}

#[test]
fn the_commands_exit_code_passes_through() {
    let queue = TestQueue::new(1);
    std::fs::write(queue.file("not-executable"), "#!/bin/sh\n").unwrap();
    let cases: [(&[&str], i32); 3] = [
        (&["sh", "-c", "exit 3"], 3),
        (&["./no-such-program"], 127),
        (&["./not-executable"], 126),
    ];
    for (command, code) in cases {
        let mut args = vec!["--"];
        args.extend(command);
        let ended = status(&mut queue.hogtop(&args));
        assert_eq!(ended.code(), Some(code), "{command:?}");
    }
}

#[test]
fn hogtop_failing_itself_exits_125() {
    let queue = TestQueue::new(1);
    let ended = status(queue.hogtop(&["--", "true"]).env("HOGTOP_BUDGET", "none"));
    assert_eq!(ended.code(), Some(125));
}

#[test]
fn a_queue_folder_that_is_a_symbolic_link_is_refused() {
    let queue = TestQueue::new(1);
    let elsewhere = queue.file("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, queue.home()).unwrap();

    let printed = output(&mut queue.hogtop(&["--", "true"]));
    assert_eq!(printed.status.code(), Some(125));
    let said = stderr(&printed);
    assert!(said.contains("symbolic link"), "{said}");
    assert!(!elsewhere.join("live").exists());
}

#[test]
fn signals_to_the_wrapper_reach_the_command() {
    let queue = TestQueue::new(1);
    for (name, signal, code) in [
        ("INT", libc::SIGINT, 2),
        ("TERM", libc::SIGTERM, 15),
        ("HUP", libc::SIGHUP, 1),
    ] {
        let ready = format!("{name}.ready");
        let script = format!(
            "trap 'exit 2' INT; trap 'exit 15' TERM; trap 'exit 1' HUP; \
             touch {ready}; while [ -f {ready} ]; do sleep 0.01; done"
        );
        // An agent's command, outside the foreground process group of any
        // terminal.
        let mut wrapper = queue
            .hogtop(&["--", "sh", "-c", &script])
            .process_group(0)
            .spawn()
            .expect("hogtop starts");
        queue.wait_for_file(&ready);
        send(&wrapper, signal);
        assert_eq!(finish(&mut wrapper).code(), Some(code), "SIG{name}");
    }
}

#[test]
fn a_command_ended_by_a_signal_ends_hogtop_with_that_signal() {
    let queue = TestQueue::new(1);
    let mut wrapper = queue
        .hogtop(&[
            "--",
            "sh",
            "-c",
            "touch ready; while [ -f ready ]; do sleep 0.01; done",
        ])
        .process_group(0)
        .spawn()
        .expect("hogtop starts");
    queue.wait_for_file("ready");
    send(&wrapper, libc::SIGTERM);
    assert_eq!(finish(&mut wrapper).signal(), Some(libc::SIGTERM));

    // A shell reads it as 128 plus the signal number.
    let script = r#""$0" -- sh -c 'kill -TERM $$'; echo $?"#;
    let printed = output(
        queue
            .command("sh")
            .args(["-c", script, env!("CARGO_BIN_EXE_hogtop")]),
    );
    assert_eq!(stdout(&printed), "143");
}

const PRINT_WORKERS: &str =
    "echo $HOGTOP_CPUS $VITEST_MAX_WORKERS $CARGO_BUILD_JOBS $GOMAXPROCS $HOGTOP_HELD";

#[test]
fn the_command_gets_a_worker_count_for_its_share_of_the_budget() {
    let queue = TestQueue::new(2);
    let half = (cores() / 2).max(1);
    let printed = output(&mut queue.hogtop(&["--", "sh", "-c", PRINT_WORKERS]));
    let words: Vec<_> = stdout(&printed).split(' ').map(str::to_owned).collect();
    assert_eq!(words[..4], vec![half.to_string(); 4], "{words:?}");
    assert_eq!(words.len(), 5, "HOGTOP_HELD is set: {words:?}");

    let printed =
        output(&mut queue.hogtop(&["--cost", "5", "--", "sh", "-c", "echo $HOGTOP_CPUS"]));
    assert_eq!(stdout(&printed), cores().to_string());
}

#[test]
fn worker_variables_the_caller_set_are_kept() {
    let queue = TestQueue::new(1);
    let printed = output(
        queue
            .hogtop(&["--", "sh", "-c", PRINT_WORKERS])
            .env("HOGTOP_CPUS", "99")
            .env("VITEST_MAX_WORKERS", "3")
            .env("GOMAXPROCS", "4"),
    );
    let cpus = cores().to_string();
    let words: Vec<_> = stdout(&printed).split(' ').map(str::to_owned).collect();
    assert_eq!(words[..4], [cpus.clone(), "3".into(), cpus, "4".into()]);
}

#[test]
fn a_damaged_record_file_costs_only_that_record() {
    let queue = TestQueue::new(1);
    assert_eq!(status(&mut queue.hogtop(&["--", "true"])).code(), Some(0));
    let live = queue.home().join("live");
    std::fs::write(live.join("3.json"), "{\"record\": \"hol").unwrap();
    std::fs::write(live.join("4.json"), "").unwrap();

    let printed = output(&mut queue.hogtop(&["--", "true"]));
    assert_eq!(printed.status.code(), Some(0));
    let warnings = stderr(&printed);
    for name in ["3.json", "4.json"] {
        assert!(warnings.contains(name), "no warning for {name}: {warnings}");
        assert!(!live.join(name).exists(), "{name} is still there");
    }
}

#[test]
fn a_live_record_with_a_budget_of_zero_is_damaged() {
    let queue = TestQueue::new(1);
    let mut wrapper = queue.blocker("a").spawn().expect("hogtop starts");
    queue.wait_for_file("a.started");
    let holder = queue.holders().remove(0);
    queue.release("a");
    assert_eq!(finish(&mut wrapper).code(), Some(0));

    let zero = Holder {
        ticket: Ticket(7),
        budget: BudgetPoints(0),
        ..holder
    };
    let path = queue.home().join("live").join("7.json");
    std::fs::write(&path, serde_json::to_string(&Record::Holder(zero)).unwrap()).unwrap();
    let held = std::fs::File::open(&path).unwrap();
    rustix::fs::flock(&held, rustix::fs::FlockOperation::LockExclusive).unwrap();

    let printed = output(&mut queue.hogtop(&["--", "true"]));
    assert_eq!(printed.status.code(), Some(0), "{}", stderr(&printed));
    assert!(stderr(&printed).contains("7.json"), "{}", stderr(&printed));
}

#[test]
fn a_holder_record_names_the_wrapper_process() {
    let queue = TestQueue::new(1);
    let mut wrapper = queue.blocker("a").spawn().expect("hogtop starts");
    queue.wait_for_file("a.started");
    let pids: Vec<_> = queue.holders().iter().map(|holder| holder.pid).collect();
    assert_eq!(pids, [Pid(wrapper.id())]);
    queue.release("a");
    assert_eq!(finish(&mut wrapper).code(), Some(0));
}
