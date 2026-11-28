mod queue_support;

use std::process::{Command, Output};

use queue_support::{TestQueue, read};

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn cores() -> u64 {
    std::thread::available_parallelism().unwrap().get() as u64
}

#[test]
fn max_wait_exits_75_and_a_later_call_keeps_its_place() {
    let queue = TestQueue::new(1);
    let mut holder = queue.blocker("a").spawn().expect("hogtop starts");
    queue.wait_for_file("a.started");

    let b = ["--max-wait", "0", "--", "sh", "-c", "echo b >> order"];
    let gave_up = queue.hogtop(&b).status().expect("hogtop runs");
    assert_eq!(gave_up.code(), Some(75));

    let mut c = queue
        .hogtop(&["--", "sh", "-c", "echo c >> order"])
        .spawn()
        .expect("hogtop starts");
    queue.wait_for_waiters(1);
    // The same owner, folder and command; only --max-wait differs.
    let mut b_again = queue
        .hogtop(&["--", "sh", "-c", "echo b >> order"])
        .spawn()
        .expect("hogtop starts");
    queue.wait_for_waiters(2);

    queue.release("a");
    for job in [&mut holder, &mut c, &mut b_again] {
        assert_eq!(job.wait().expect("hogtop exits").code(), Some(0));
    }
    assert_eq!(read(&queue.file("order")), "b\nc\n");
}

#[test]
fn the_commands_exit_code_passes_through() {
    let queue = TestQueue::new(1);
    let cases: [(&[&str], i32); 3] = [
        (&["sh", "-c", "exit 3"], 3),
        (&["sh", "-c", "kill -TERM $$"], 128 + 15),
        (&["./no-such-program"], 127),
    ];
    for (command, code) in cases {
        let mut args = vec!["--"];
        args.extend(command);
        let status = queue.hogtop(&args).status().expect("hogtop runs");
        assert_eq!(status.code(), Some(code), "{command:?}");
    }
}

#[test]
fn hogtop_failing_itself_exits_125() {
    let queue = TestQueue::new(1);
    let status = queue
        .hogtop(&["--", "true"])
        .env("HOGTOP_BUDGET", "none")
        .status()
        .expect("hogtop runs");
    assert_eq!(status.code(), Some(125));
}

#[test]
fn signals_to_the_wrapper_reach_the_command() {
    let queue = TestQueue::new(1);
    for (signal, code) in [("INT", 2), ("TERM", 15), ("HUP", 1)] {
        let ready = format!("{signal}.ready");
        let script = format!(
            "trap 'exit 2' INT; trap 'exit 15' TERM; trap 'exit 1' HUP; \
             touch {ready}; while [ -f {ready} ]; do sleep 0.01; done"
        );
        let mut wrapper = queue
            .hogtop(&["--", "sh", "-c", &script])
            .spawn()
            .expect("hogtop starts");
        queue.wait_for_file(&ready);
        let sent = Command::new("kill")
            .args([format!("-{signal}"), wrapper.id().to_string()])
            .status()
            .expect("kill runs");
        assert!(sent.success());
        assert_eq!(wrapper.wait().unwrap().code(), Some(code), "SIG{signal}");
    }
}

#[test]
fn a_command_ended_by_a_forwarded_signal_exits_128_plus_it() {
    let queue = TestQueue::new(1);
    let mut wrapper = queue
        .hogtop(&[
            "--",
            "sh",
            "-c",
            "touch ready; while [ -f ready ]; do sleep 0.01; done",
        ])
        .spawn()
        .expect("hogtop starts");
    queue.wait_for_file("ready");
    let sent = Command::new("kill")
        .args(["-TERM".to_owned(), wrapper.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(sent.success());
    assert_eq!(wrapper.wait().unwrap().code(), Some(128 + 15));
}

const PRINT_WORKERS: &str =
    "echo $HOGTOP_CPUS $VITEST_MAX_WORKERS $CARGO_BUILD_JOBS $GOMAXPROCS $HOGTOP_HELD";

#[test]
fn the_command_gets_a_worker_count_for_its_share_of_the_budget() {
    let queue = TestQueue::new(2);
    let half = (cores() / 2).max(1);
    let output = queue
        .hogtop(&["--", "sh", "-c", PRINT_WORKERS])
        .output()
        .expect("hogtop runs");
    let words: Vec<_> = stdout(&output).split(' ').map(str::to_owned).collect();
    assert_eq!(words[..4], vec![half.to_string(); 4], "{words:?}");
    assert_eq!(words.len(), 5, "HOGTOP_HELD is set: {words:?}");

    // A cost above the budget takes the whole budget instead of waiting forever.
    let output = queue
        .hogtop(&["--cost", "5", "--", "sh", "-c", "echo $HOGTOP_CPUS"])
        .output()
        .expect("hogtop runs");
    assert_eq!(stdout(&output), cores().to_string());
}

#[test]
fn worker_variables_the_caller_set_are_kept() {
    let queue = TestQueue::new(1);
    let output = queue
        .hogtop(&["--", "sh", "-c", PRINT_WORKERS])
        .env("HOGTOP_CPUS", "99")
        .env("VITEST_MAX_WORKERS", "3")
        .env("GOMAXPROCS", "4")
        .output()
        .expect("hogtop runs");
    let cpus = cores().to_string();
    let words: Vec<_> = stdout(&output).split(' ').map(str::to_owned).collect();
    assert_eq!(words[..4], [cpus.clone(), "3".into(), cpus, "4".into()]);
}
