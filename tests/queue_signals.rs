mod queue_support;

use std::thread;
use std::time::Duration;

use queue_support::{Terminal, TestQueue, finish, read, status};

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

/// Builds `COUNT_SIGINTS` in the work folder with the C compiler that Rust
/// links with.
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

#[test]
fn ctrl_c_in_a_terminal_reaches_the_command_once() {
    let queue = TestQueue::new(1);
    let mut terminal = Terminal::open();
    let counter = sigint_counter(&queue);
    let mut wrapper = terminal.spawn(&mut queue.hogtop(&["--", &counter]));
    queue.wait_for_file("ready");

    terminal.press_ctrl_c();
    // Room for a second, forwarded SIGINT to arrive.
    thread::sleep(Duration::from_millis(500));
    std::fs::write(queue.file("stop"), "").unwrap();

    assert_eq!(finish(&mut wrapper).code(), Some(0));
    assert_eq!(read(&queue.file("ints")), "1", "SIGINTs the command saw");
}
