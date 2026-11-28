//! The live view and the `--once` output.

pub mod model;

use anyhow::bail;

use crate::cli::Format;

/// Shows the live view until the person quits.
pub fn live() -> anyhow::Result<()> {
    bail!("not implemented yet")
}

/// Prints one sample.
pub fn once(_format: Format) -> anyhow::Result<()> {
    bail!("not implemented yet")
}
