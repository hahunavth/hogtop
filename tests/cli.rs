use std::process::{Command, Output};

fn hogtop(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hogtop"))
        .args(args)
        .output()
        .expect("hogtop runs")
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
}

#[test]
fn each_command_reports_not_implemented_with_exit_code_2() {
    for args in [
        &[][..],
        &["--once"],
        &["--once", "--json"],
        &["--cost", "2", "--max-wait", "100", "--", "true"],
    ] {
        let output = hogtop(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(stderr(&output).contains("not implemented yet"), "{args:?}");
    }
}

#[test]
fn rejects_options_that_do_not_fit_together() {
    for args in [
        &["--json"][..],
        &["--cost", "2"],
        &["--max-wait", "100"],
        &["--cost", "0", "--", "true"],
        &["--once", "--", "true"],
        &["true"],
    ] {
        let output = hogtop(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(stderr(&output).starts_with("error:"), "{args:?}");
    }
}
