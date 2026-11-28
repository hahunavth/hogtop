//! The heavy commands hogtop groups into workloads. A new command is one row.

use super::process::Proc;

pub struct HeavyRow {
    /// The workload's label: `vitest`, `cargo`.
    pub label: &'static str,
    pub matches: Matches,
}

pub enum Matches {
    /// The process runs as one of these names, see [`Proc::executables`].
    Executable(&'static [&'static str]),
    /// An interpreter (node, bun, deno, python) runs a file of this package or
    /// name: an argument has a path segment equal to it, or equal to it once
    /// its extension is dropped (`.../node_modules/vitest/vitest.mjs`, `-m pytest`).
    Script(&'static [&'static str]),
    /// The executable, then one of these as its first argument that is not a flag.
    Subcommand(&'static str, &'static [&'static str]),
    /// The executable, with one of these among its arguments.
    Argument(&'static str, &'static [&'static str]),
}

pub const HEAVY: &[HeavyRow] = &[
    HeavyRow {
        label: "vitest",
        matches: Matches::Script(&["vitest"]),
    },
    HeavyRow {
        label: "jest",
        matches: Matches::Script(&["jest", "jest-cli"]),
    },
    HeavyRow {
        label: "playwright",
        matches: Matches::Script(&["playwright", "@playwright", "playwright-core"]),
    },
    HeavyRow {
        label: "tsc",
        matches: Matches::Script(&["tsc"]),
    },
    HeavyRow {
        label: "tsgo",
        matches: Matches::Executable(&["tsgo"]),
    },
    HeavyRow {
        label: "tsgo",
        matches: Matches::Script(&["tsgo"]),
    },
    HeavyRow {
        label: "pytest",
        matches: Matches::Script(&["pytest"]),
    },
    HeavyRow {
        label: "bun test",
        matches: Matches::Subcommand("bun", &["test"]),
    },
    HeavyRow {
        label: "cargo",
        matches: Matches::Executable(&["cargo"]),
    },
    HeavyRow {
        label: "rustc",
        matches: Matches::Executable(&["rustc"]),
    },
    HeavyRow {
        label: "go",
        matches: Matches::Subcommand("go", &["build", "test", "run", "vet", "install"]),
    },
    HeavyRow {
        label: "gradle",
        matches: Matches::Executable(&["gradle"]),
    },
    HeavyRow {
        label: "gradle",
        matches: Matches::Argument(
            "java",
            &[
                "org.gradle.launcher.daemon.bootstrap.GradleDaemon",
                "org.gradle.wrapper.GradleWrapperMain",
            ],
        ),
    },
    HeavyRow {
        label: "docker compose",
        matches: Matches::Subcommand("docker", &["compose"]),
    },
    HeavyRow {
        label: "docker compose",
        matches: Matches::Executable(&["docker-compose"]),
    },
    HeavyRow {
        label: "chromium",
        matches: Matches::Executable(&[
            "chrome-headless-shell",
            "headless_shell",
            "chromium",
            "chromium-browser",
            "Chromium",
            "Google Chrome for Testing",
        ]),
    },
];

/// The label of the heavy command this process runs, if it runs one. hogtop
/// itself never is one, even when it runs `hogtop -- vitest` as a script.
pub fn heavy_label(process: &Proc) -> Option<&'static str> {
    if process.executables().any(|name| name == HOGTOP) {
        return None;
    }
    HEAVY
        .iter()
        .find(|row| row.matches.matches(process))
        .map(|row| row.label)
}

const HOGTOP: &str = "hogtop";

/// Whether this process is `hogtop -- <cmd>`: the file name of its `argv[0]`
/// is `hogtop`, and `--` is among its arguments.
pub fn queue_wrapper(process: &Proc) -> bool {
    process.invoked_as() == HOGTOP && process.argv.iter().skip(1).any(|arg| arg == "--")
}

impl Matches {
    fn matches(&self, process: &Proc) -> bool {
        let runs_as = |name: &str| process.executables().any(|it| it == name);
        let args = || process.argv.iter().skip(1).map(String::as_str);
        match self {
            Matches::Executable(names) => names.iter().any(|name| runs_as(name)),
            Matches::Script(names) => {
                process.interpreted()
                    && args().any(|arg| {
                        arg.split('/').any(|segment| {
                            names.contains(&segment) || names.contains(&stem(segment))
                        })
                    })
            }
            Matches::Subcommand(executable, subcommands) => {
                runs_as(executable)
                    && args()
                        .find(|arg| !arg.starts_with('-'))
                        .is_some_and(|arg| subcommands.contains(&arg))
            }
            Matches::Argument(executable, wanted) => {
                runs_as(executable) && args().any(|arg| wanted.contains(&arg))
            }
        }
    }
}

/// A file name without its script extension: `vitest.mjs` is `vitest`, but
/// `vitest.config.ts` is `vitest.config`.
fn stem(segment: &str) -> &str {
    const EXTENSIONS: &[&str] = &[".js", ".mjs", ".cjs", ".ts", ".mts", ".py"];
    EXTENSIONS
        .iter()
        .find_map(|extension| segment.strip_suffix(extension))
        .unwrap_or(segment)
}
