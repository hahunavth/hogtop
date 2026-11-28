# hogtop design

hogtop shows which coding agent is using your machine, and it makes their heavy commands take turns.

This document explains the problem, the decisions, and the scope of v0.1. It is the explanation for contributors. The README is for users.

## The problem

Several coding agents and one person share a machine. Each agent is in its own git worktree, and each agent starts heavy work without knowing about the others: test suites, builds, Docker Compose stacks, and headless browsers.

One measurement, on a 10-core Mac with 24 GB of memory, on 2026-11-28:

- The load average was 49, and CPU idle was 0%.
- Swap use was 7.6 GB of 9.2 GB.
- Three agent sessions ran test suites at the same time.
- One Vitest run started 9 workers, because Vitest 4 defaults to the core count minus one.
- A Compose stack from one worktree had been idle for 21 hours.

Two questions had no quick answer:

- Which agent started this work?
- Which worktree owns that stack?

The answers took `ps`, `lsof`, and `docker inspect`, joined by hand.

## What exists, and what is missing

Several tools already queue heavy commands for agents. Some of them are below.

| Tool | Approach |
| --- | --- |
| [block/agent-task-queue](https://github.com/block/agent-task-queue) | MCP server and `tq` CLI. FIFO queues. The command runs in the server, and its output goes to a log file. |
| [mokevnin/heavy](https://github.com/mokevnin/heavy) | A counting semaphore on `flock`. A nested call runs at once. |
| [mcclowes/turnstile](https://github.com/mcclowes/turnstile) | PATH shims and a daemon. Memory-aware. macOS 26 only. |
| [vannt-dev/calmrun](https://github.com/vannt-dev/calmrun) | A wrapper with budget points, worker hints, a memory gate, leases, and agent hooks. |
| [takuyaabe11/switchyard](https://github.com/takuyaabe11/switchyard) | A Claude Code plugin with CPU shares, named locks, and a measure class. |

Every tool in this list starts from the queue. A queue helps only when every agent sends its commands through it, and agents do not. Turnstile issue [#137](https://github.com/mcclowes/turnstile/issues/137) counted 14 days of commands that went around its queue: 7,227 from Codex and 149 from Claude Code. Most of them ran `node vitest`. A queue cannot see the work that skips it.

hogtop starts from the view. The first command needs no setup and shows every heavy workload, its owner, and whether that workload waited its turn. The queue comes second, and the view shows whether the agents use it.

## Goals

1. `hogtop` shows the agent session, the worktree, and the Docker Compose stack behind CPU, memory, and swap use, with no setup.
2. `hogtop -- <command>` runs a heavy command when the machine has room, and runs it with a worker count that fits the room.
3. A slot can stay held for a Compose stack for as long as the stack's containers run. No existing tool does this. calmrun's `hold` ends after a fixed time, and heavy has no hold.
4. An agent never waits longer than its shell tool allows. Claude Code stops a Bash call after 2 minutes by default.

## Non-goals

- hogtop does not run commands for the caller or store their output. agent-task-queue does that.
- hogtop installs no PATH shims. Shims miss `node_modules/.bin` and agent sandboxes.
- hogtop does not give worktrees their own ports or databases. agentgc does that.
- hogtop does not delete files, caches, or Docker images.
- hogtop never stops or pauses a process unless the person asks for it in the view.
- hogtop coordinates one machine. It does not send work to other machines.

## Guarantees

Each guarantee has a test that runs in CI on macOS and Linux.

- The view counts each process and each container once. It assigns each one to exactly one owner, or it marks the process or container as unowned.
- The queue never admits more than its budget. The default budget is a quarter of the cores.
- A slot stays held until every process of the command has exited. The command's processes inherit the lock file, so the kernel frees the slot only after the last of them exits, including after a `kill -9`. heavy 0.1.2 fails this check. In a test on 2026-11-28, a killed wrapper freed its slot at once while the job kept running outside the cap.
- A `hogtop` call inside a held slot runs at once, so a nested call never deadlocks.
- A wait that reaches `--max-wait` exits with code 75 and keeps its place in the line for 10 minutes.

## Data model

The view and the queue share one model. Each sample of the machine builds the model again.

```
Machine     cores (performance, efficiency), memory, swap, Docker VM limits
Owner       agent session (optional) + worktree (optional)
AgentSession  pid and start time of the nearest agent ancestor process,
              kind (claude, codex, opencode, gemini, cursor-agent, ...)
Worktree    git top-level folder of a process cwd or of a Compose working_dir
Workload    the processes and containers of one command or one Compose project,
              with one Owner and one label (vitest, playwright, cargo, compose:<project>)
Sample      CPU, resident memory, and process count of one Workload at one time
Holder      pool, budget points, Owner, label, since, liveness rule
Waiter      ticket, pool, points, Owner, place in line, since
```

The liveness rule of a Holder is one of these:

- The holder process is alive. The `flock` on the slot file proves it.
- A given pid is alive. This is the rule for `hold --while <pid>`.
- The Compose project has at least one running container. This is the rule for `hold --compose <project>`.

Owner resolution uses two facts that were checked on the machine above:

- A process belongs to the agent session of its nearest ancestor that is an agent process. One observed chain was `yes`, `zsh`, `claude`, `zsh`, `login`, and the orchestrator app.
- A Compose container carries the label `com.docker.compose.project.working_dir`. The git top-level folder of that path is the worktree.

## Commands

```
hogtop                                live view
hogtop --once [--json]                one sample, for agents and scripts
hogtop -- <command>                   wait for room, run, free the slot
hogtop --cost 2 -- <command>          take 2 budget points
hogtop --max-wait 100 -- <command>    give up after 100 s with exit 75, keep the place
hogtop hold --while <pid>             hold a slot while a process lives
hogtop hold --compose <project>       hold a slot while a Compose project runs
hogtop init                           print setup for the agents found on this machine
```

`hogtop -- <command>` gives the command a worker count through the variables its tools read: `HOGTOP_CPUS`, `VITEST_MAX_WORKERS`, `CARGO_BUILD_JOBS`, and `GOMAXPROCS`. hogtop sets a variable only when the caller has not set it. Environment variables pass through task runners such as `nx`, `pnpm`, and `mise` to the test runner. calmrun 0.6.0 appends `--maxWorkers` instead, so in a test it gave no hint to any command that ran Vitest through `nx`.

`hogtop -- true` adds less than 20 ms. In the same test, the median was 118 ms for calmrun and 9 ms for heavy. Agents call the wrapper on every heavy command, so the overhead adds up.

## Scope of v0.1

v0.1 has the view and a plain queue.

- **In v0.1.** The live view and `--once --json` on macOS and Linux. Owners for Claude Code, Codex, and opencode sessions, for worktrees, and for Compose projects. The view marks idle stacks, work that skipped the queue, and runs with many workers. `hogtop -- <command>` with budget points, nesting, `--max-wait`, and worker variables.
- **In v0.2.** `hold --while` and `hold --compose`, a memory and swap gate, `hogtop init` with agent hooks, and Windows.
- **Later.** A measure class that waits for an empty machine, and priority for the person's own commands.

v0.2 is the first release published to package registries, so the first published version has both the view and the queue.

## Implementation choices

- **Rust.** The queue relies on `flock`, which frees a lock when the holder dies, and Node has no `flock`. Rust also gives one binary for each platform.
- **Processes** come from the `sysinfo` crate, which reads the cwd of each process on macOS and Linux.
- **Containers** come from the Docker Engine API over its socket. The docker CLI is not required.
- **The view** uses `ratatui`.
- **Releases** use `cargo-dist` for Homebrew, the shell and PowerShell installers, and an npm package, so `npx hogtop` works. release-please writes the changelog.
- **License.** Apache-2.0.

## How we prove it

- `tests/queue_race.rs` starts 50 jobs on 2 slots and checks that the overlap never exceeds 2. It also kills a holder with `kill -9` and checks that a nested call runs at once.
- Owner resolution has tests on recorded process trees and container lists. They run without Docker.
- `bench/` replays the measurement above with three agent sessions that start test suites together. It records wall time and peak load with and without hogtop. The README shows these numbers.

## Open questions

- Should the view offer to stop an idle Compose stack after the person confirms?
- Should the person's own commands go ahead of agent commands in v0.1?
