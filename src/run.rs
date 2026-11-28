//! The wrapper: worker variables, spawn, signals, exit code.

use std::process::ExitCode;

use anyhow::bail;

use crate::cli::RunRequest;

/// Waits for room, runs the command, and returns its exit code.
pub fn run(_request: RunRequest) -> anyhow::Result<ExitCode> {
    bail!("not implemented yet")
}
