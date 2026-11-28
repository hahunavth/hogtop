use std::process::ExitCode;

use hogtop::cli::Invocation;
use hogtop::run::EXIT_HOGTOP_FAILED;
use hogtop::{run, view};

fn main() -> ExitCode {
    let invocation = match Invocation::try_parse_from(std::env::args_os()) {
        Ok(invocation) => invocation,
        // --help and --version print to stdout and exit with 0.
        Err(done) if !done.use_stderr() => done.exit(),
        Err(usage) => {
            let _ = usage.print();
            return ExitCode::from(EXIT_HOGTOP_FAILED);
        }
    };
    let outcome = match invocation {
        Invocation::Live => view::live().map(|()| ExitCode::SUCCESS),
        Invocation::Once(format) => view::once(format).map(|()| ExitCode::SUCCESS),
        Invocation::Run(request) => run::run(request),
    };
    outcome.unwrap_or_else(|error| {
        eprintln!("hogtop: {error:#}");
        ExitCode::from(EXIT_HOGTOP_FAILED)
    })
}
