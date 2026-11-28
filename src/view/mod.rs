//! The live view and the `--once` output.

pub mod model;
pub mod text;

use anyhow::bail;

use crate::cli::Format;
use text::{Screen, Tone};

/// Shows the live view until the person quits.
pub fn live() -> anyhow::Result<()> {
    bail!("not implemented yet")
}

/// Prints one sample.
pub fn once(_format: Format) -> anyhow::Result<()> {
    bail!("not implemented yet")
}

/// The screen as text, with ANSI colours on the notes when `color` is set.
pub fn plain(screen: &Screen, color: bool) -> String {
    let mut out = String::new();
    for line in &screen.lines {
        for span in &line.spans {
            match (color, span.tone) {
                (true, Tone::Warn) => out += &format!("\x1b[33m{}\x1b[0m", span.text),
                (true, Tone::Alarm) => out += &format!("\x1b[31m{}\x1b[0m", span.text),
                _ => out += &span.text,
            }
        }
        out.truncate(out.trim_end_matches(' ').len());
        out.push('\n');
    }
    out
}
