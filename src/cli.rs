//! Argument parsing. The parsed arguments become one `Invocation`.

use std::ffi::OsString;
use std::time::Duration;

use clap::Parser;

use crate::model::BudgetPoints;

/// What the user asked hogtop to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Invocation {
    Live,
    Once(Format),
    Run(RunRequest),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Text,
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRequest {
    pub cost: BudgetPoints,
    /// `None` waits for as long as it takes.
    pub max_wait: Option<Duration>,
    /// The program and its arguments; never empty.
    pub command: Vec<OsString>,
}

impl Invocation {
    /// Parses the arguments, the program name first. On `--help`, `--version`
    /// or a usage error, the error prints itself and carries the exit code.
    pub fn try_parse_from<I, T>(args: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        Args::try_parse_from(args).map(Self::from)
    }
}

const AFTER_HELP: &str = "\
Examples:
  hogtop                          Watch CPU, memory and swap by agent, worktree and Compose stack
  hogtop --once --json            Print one sample as JSON, for agents and scripts
  hogtop -- pnpm test             Wait until the machine has room, then run the tests
  hogtop --cost 2 -- cargo build  Take 2 budget points for a heavier command
  hogtop --max-wait 100 -- make   Give up after 100 s with exit code 75, keeping the place in line

A command run through hogtop gets its worker count in HOGTOP_CPUS, always, and in
VITEST_MAX_WORKERS, CARGO_BUILD_JOBS and GOMAXPROCS unless the caller already set them.";

#[derive(Parser, Debug)]
#[command(
    name = "hogtop",
    version,
    about = "Shows which coding agent is using your machine, and makes their heavy commands take turns.",
    after_help = AFTER_HELP,
)]
struct Args {
    /// Print one sample and exit, instead of the live view
    #[arg(long, conflicts_with = "command")]
    once: bool,

    /// With --once, print JSON instead of a table
    #[arg(long, requires = "once")]
    json: bool,

    /// Budget points the command takes while it runs
    #[arg(
        long,
        value_name = "N",
        default_value_t = 1,
        value_parser = clap::value_parser!(u32).range(1..),
        requires = "command"
    )]
    cost: u32,

    /// Stop waiting after SECONDS, exit with code 75, and keep the place in line for 10 minutes
    #[arg(long, value_name = "SECONDS", requires = "command")]
    max_wait: Option<u64>,

    /// The command to run when the machine has room, after `--`
    #[arg(last = true, value_name = "COMMAND")]
    command: Vec<OsString>,
}

impl From<Args> for Invocation {
    fn from(args: Args) -> Self {
        if !args.command.is_empty() {
            return Invocation::Run(RunRequest {
                cost: BudgetPoints(args.cost),
                max_wait: args.max_wait.map(Duration::from_secs),
                command: args.command,
            });
        }
        match (args.once, args.json) {
            (false, _) => Invocation::Live,
            (true, false) => Invocation::Once(Format::Text),
            (true, true) => Invocation::Once(Format::Json),
        }
    }
}
