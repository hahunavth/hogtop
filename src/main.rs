use std::process::ExitCode;

use hogtop::cli::Invocation;
use hogtop::{run, view};

fn main() -> ExitCode {
    let invocation = match Invocation::try_parse_from(std::env::args_os()) {
        Ok(invocation) => invocation,
        Err(error) => error.exit(),
    };
    let outcome = match invocation {
        Invocation::Live => view::live().map(|()| ExitCode::SUCCESS),
        Invocation::Once(format) => view::once(format).map(|()| ExitCode::SUCCESS),
        Invocation::Run(request) => run::run(request),
    };
    outcome.unwrap_or_else(|error| {
        eprintln!("hogtop: {error:#}");
        ExitCode::from(2)
    })
}
