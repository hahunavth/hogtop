mod queue_support;

use std::process::{Command, Output};

use queue_support::{stderr, stdout};

fn hogtop(args: &[&str]) -> Output {
    queue_support::output(Command::new(env!("CARGO_BIN_EXE_hogtop")).args(args))
}

#[test]
fn help_lists_every_v0_1_command() {
    let output = hogtop(&["--help"]);
    assert_eq!(output.status.code(), Some(0));
    let help = stdout(&output);
    for flag in ["--once", "--json", "--cost", "--max-wait", "[COMMAND]..."] {
        assert!(help.contains(flag), "--help lacks {flag}:\n{help}");
    }
    assert_eq!(hogtop(&["--version"]).status.code(), Some(0));
}

#[test]
fn the_live_view_without_a_terminal_exits_125_and_names_once() {
    let output = hogtop(&[]);
    assert_eq!(output.status.code(), Some(125));
    assert!(
        stderr(&output).contains("hogtop --once"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_bad_budget_is_rejected_the_same_way_by_the_view_and_the_wrapper() {
    let home = tempfile::tempdir().expect("temporary folder");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_hogtop"))
            .args(args)
            .env("HOGTOP_HOME", home.path())
            .env("HOGTOP_BUDGET", "0")
            .env_remove("HOGTOP_HELD")
            .output()
            .expect("hogtop starts")
    };
    let view = run(&["--once"]);
    let wrapper = run(&["--", "true"]);
    assert_eq!(view.status.code(), Some(125));
    assert_eq!(wrapper.status.code(), Some(125));
    assert_eq!(stderr(&view), stderr(&wrapper));
    assert!(stderr(&view).contains("HOGTOP_BUDGET"), "{}", stderr(&view));
}

#[test]
fn rejects_options_that_do_not_fit_together_with_exit_code_125() {
    for args in [
        &["--json"][..],
        &["--cost", "2"],
        &["--max-wait", "100"],
        &["--cost", "0", "--", "true"],
        &["--max-wait", "1m", "--", "true"],
        &["--once", "--", "true"],
        &["true"],
    ] {
        let output = hogtop(args);
        assert_eq!(output.status.code(), Some(125), "{args:?}");
        assert!(stderr(&output).starts_with("error:"), "{args:?}");
    }
}
