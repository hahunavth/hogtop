mod queue_support;

use std::process::{Command, Output};

fn hogtop(args: &[&str]) -> Output {
    queue_support::output(Command::new(env!("CARGO_BIN_EXE_hogtop")).args(args))
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn help_lists_every_v0_1_command() {
    let output = hogtop(&["--help"]);
    assert_eq!(output.status.code(), Some(0));
    let help = String::from_utf8_lossy(&output.stdout);
    for flag in ["--once", "--json", "--cost", "--max-wait", "[COMMAND]..."] {
        assert!(help.contains(flag), "--help lacks {flag}:\n{help}");
    }
    assert_eq!(hogtop(&["--version"]).status.code(), Some(0));
}

#[test]
fn each_command_reports_not_implemented_with_exit_code_125() {
    for args in [&[][..], &["--once"], &["--once", "--json"]] {
        let output = hogtop(args);
        assert_eq!(output.status.code(), Some(125), "{args:?}");
        assert!(stderr(&output).contains("not implemented yet"), "{args:?}");
    }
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
