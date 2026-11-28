mod queue_support;

use std::os::unix::process::ExitStatusExt;
use std::thread;
use std::time::{Duration, Instant};

use queue_support::{Terminal, TestQueue, finish, read, send, status, wait_until};

/// Counts the SIGINTs it receives until the file `stop` exists, then writes
/// the count to `ints`. It counts in the handler and spins while it waits, so
/// two SIGINTs a moment apart count as two.
const COUNT_SIGINTS: &str = r#"
#include <signal.h>
#include <stdio.h>
#include <unistd.h>
static volatile sig_atomic_t seen;
static void count(int signal) { (void)signal; seen++; }
int main(void) {
    struct sigaction action = {0};
    action.sa_handler = count;
    sigaction(SIGINT, &action, 0);
    fclose(fopen("ready", "w"));
    while (access("stop", F_OK) != 0) {}
    FILE *out = fopen("ints", "w");
    fprintf(out, "%d", (int)seen);
    return fclose(out);
}
"#;

fn sigint_counter(queue: &TestQueue) -> String {
    std::fs::write(queue.file("count.c"), COUNT_SIGINTS).unwrap();
    let built = status(std::process::Command::new("cc").args([
        "-o".as_ref(),
        queue.file("count").as_os_str(),
        queue.file("count.c").as_os_str(),
    ]));
    assert!(built.success(), "cc builds the counter");
    queue.file("count").to_string_lossy().into_owned()
}

const ROOM_FOR_A_FORWARDED_SIGINT: Duration = Duration::from_millis(500);

#[test]
fn ctrl_c_in_a_terminal_reaches_the_command_once() {
    let queue = TestQueue::new(1);
    let mut terminal = Terminal::open();
    let counter = sigint_counter(&queue);
    let mut wrapper = terminal.spawn(&mut queue.hogtop(&["--", &counter]));
    queue.wait_for_file("ready");

    terminal.press_ctrl_c();
    thread::sleep(ROOM_FOR_A_FORWARDED_SIGINT);
    std::fs::write(queue.file("stop"), "").unwrap();

    assert_eq!(finish(&mut wrapper).code(), Some(0));
    assert_eq!(read(&queue.file("ints")), "1", "SIGINTs the command saw");
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn sigterm_and_sighup_restore_the_terminal_before_the_view_ends() {
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        let queue = TestQueue::new(1);
        let terminal = Terminal::open();
        let mut view = terminal.spawn(&mut queue.hogtop(&[]));
        wait_until("the live view enters the alternate screen", || {
            contains(&terminal.output(), b"\x1b[?1049h")
        });
        assert!(terminal.is_raw(), "the live view did not enter raw mode");

        send(&view, signal);
        assert_eq!(finish(&mut view).signal(), Some(signal));
        assert!(
            contains(&terminal.output(), b"\x1b[?1049l"),
            "the view kept the alternate screen"
        );
        assert!(!terminal.is_raw(), "the view kept raw mode");
    }
}

const HANGUP_TIMEOUT: Duration = Duration::from_secs(10);

fn session_alive(pgid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only checks the process group.
    if unsafe { libc::kill(-pgid, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[test]
fn a_closed_terminal_ends_the_live_view() {
    let queue = TestQueue::new(1);
    let terminal = Terminal::open();
    let mut shell = terminal.spawn(queue.command("sh").args([
        "-c",
        "\"$0\"; echo done",
        env!("CARGO_BIN_EXE_hogtop"),
    ]));
    wait_until("the live view enters the alternate screen", || {
        contains(&terminal.output(), b"\x1b[?1049h")
    });
    let pgid = shell.id() as libc::pid_t;
    terminal.hangup();

    let started = Instant::now();
    let mut exited = false;
    while started.elapsed() < HANGUP_TIMEOUT {
        exited = exited
            || shell
                .try_wait()
                .expect("the shell can be waited for")
                .is_some();
        if exited && !session_alive(pgid) {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let left = session_alive(pgid);
    // SAFETY: the test kills the session it started.
    unsafe { libc::kill(-pgid, libc::SIGKILL) };
    let _ = shell.wait();
    assert!(!left, "the view kept running after the terminal closed");
}

#[test]
fn ctrl_c_stops_a_shell_loop_around_hogtop() {
    let queue = TestQueue::new(1);
    let mut terminal = Terminal::open();
    let script = r#"for i in 1 2 3; do "$0" -- sh -c "touch ready.$i; exec sleep 30"; echo "$i" >> loop.log; done"#;
    let mut shell =
        terminal.spawn(
            queue
                .command("bash")
                .args(["-c", script, env!("CARGO_BIN_EXE_hogtop")]),
        );
    queue.wait_for_file("ready.1");

    terminal.press_ctrl_c();
    let mut ended = None;
    wait_until("the loop stops or goes on", || {
        ended = shell.try_wait().expect("the shell can be waited for");
        ended.is_some() || queue.file("ready.2").exists()
    });
    assert!(
        !queue.file("ready.2").exists(),
        "the loop went on after Ctrl-C"
    );
    assert_eq!(ended.and_then(|status| status.signal()), Some(libc::SIGINT));
    assert_eq!(read(&queue.file("loop.log")), "");
}
