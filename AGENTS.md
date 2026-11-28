# hogtop

A Rust CLI that shows which coding agent, worktree and Docker Compose stack uses the machine, and makes heavy commands take turns.

- DESIGN.md is the spec. Change it in the same commit as a behaviour change.
- The Rust toolchain is pinned in `.mise.toml` and `rust-toolchain.toml`. Run cargo through mise.

## Commands

```sh
mise exec -- cargo build
mise exec -- cargo test
mise exec -- cargo fmt --check
mise exec -- cargo clippy --all-targets -- -D warnings
```

CI (`.github/workflows/ci.yml`) runs the last three on macOS and Linux.

## Code

- `src/lib.rs` holds every module, so tests reach them. `src/main.rs` only parses the arguments and dispatches.
- `src/model.rs` holds the data model of DESIGN.md. Encode the domain in types: enums over booleans, newtypes for units, `Option` where the design says optional.

## Tests

- A test asserts behaviour a user can observe: output, exit code, files, which commands overlap. It never asserts a duration, because durations change with the machine's load.
- Tests run without Docker, except the ignored tests, which may use a real engine and run with `--ignored`. Owner resolution is tested on recorded process trees and container lists.
