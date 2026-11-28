# hogtop

hogtop shows which coding agent, worktree and Docker Compose stack is using your machine, and it makes heavy commands take turns.

You run several coding agents on one machine, each in its own git worktree, and you work there too. Each agent starts test suites, builds and Compose stacks without knowing about the others. The machine runs out of CPU and memory and starts to swap. `top` shows a list of `node` processes, and it names no agent and no worktree.

hogtop has two parts. The view shows who started each heavy workload. The queue makes heavy commands wait until the machine has room.

## Install

Install hogtop with one of these commands.

```sh
cargo install hogtop --locked
```

```sh
npm i -g hogtop
```

```sh
brew install hahunavth/tap/hogtop
```

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/hahunavth/hogtop/releases/latest/download/hogtop-installer.sh | sh
```

`cargo install` builds from source and needs Rust 1.100 or later. The other three download a prebuilt binary from GitHub Releases. To open the view once without installing, run `npx hogtop`.

## The view

Run `hogtop` with no arguments. It needs no setup and no config file. It samples the machine once a second and groups the processes by the agent session that started them.

```text
hogtop · 10 cores · load 14.2 · CPU 78% · mem 19.6/24G · swap 3.4/8.0G
docker: Docker Desktop, 3 containers · queue: 2/2 points, 1 waiting

SESSION / WORK                                    CPU   MEM  AGE  NOTE
claude 34669  app                                246%  1.6G
  vitest (10)                                    229%  840M   2m  skipped queue
                                                                  9 workers
  other processes (8)                             17%  760M
codex 41022  api                                 163%  1.2G
  cargo (6)                                      158%  980M   1m  queued
  other processes (4)                              5%  220M
you                                               41%  430M
  playwright (5) · web                            41%  430M  40s  queued
compose stacks
  api-tests · api                                  0%  210M  21h  idle, up 21h
+6 quiet sessions                                  2%  1.9G
unowned (612 processes)                           96%  7.4G

QUEUE             WORKTREE            COMMAND                       PTS     WAIT
running  codex    api                 cargo                           1       1m
running  you      web                 playwright                      1      41s
next     claude   app-2               pnpm test                       1      35s

q quit  ctrl-c quit  ↑↓ select  enter details  s sort: cpu  ? help
```

The header shows the cores, the 1-minute load, the CPU of the whole machine, memory and swap. Its second line names the Docker engine and shows the queue's points in use of the budget.

The table has these rows:

- **Agent sessions.** One row per session, with the agent, its pid and its worktree. hogtop knows `claude`, `codex`, `opencode`, `gemini` and `cursor-agent`.
- **Heavy workloads.** They are indented below their session, with their process count. A workload is a test runner, a build or a headless browser: Vitest, Jest, Playwright, `tsc`, `tsgo`, pytest, `bun test`, Cargo, `rustc`, Go, Gradle, `docker compose` or Chromium. A workload in another worktree than its session's shows its own worktree after a `·`.
- **`you`.** Heavy workloads that no agent started.
- **Compose stacks.** One row per Compose project, with the worktree it was started from.
- **Quiet sessions.** A session whose CPU and every workload are under 1% of one core folds into one row with the other quiet sessions.
- **Unowned.** Every process with no agent ancestor and no heavy workload.

The NOTE column says what needs a look:

| Note | Meaning |
| --- | --- |
| `skipped queue` | The heavy command did not run through `hogtop -- <command>`. |
| `queued` | The heavy command runs in a queue slot. |
| `idle, up <age>` | The Compose stack uses under 1% of one core. hogtop keeps no history across runs, so the age is how long the stack has been up. |
| `<N> workers` | The command has more worker processes than half the cores. |

The queue panel lists the commands that run, then the ones that wait in the order they will start, then the kept places.

| Key | Action |
| --- | --- |
| `q`, Esc | Quit. Esc first closes an open pane. |
| Ctrl-C | Quit from any pane. |
| ↑ ↓, `j` `k` | Select a row. |
| Enter | Show the process chain from the agent to the workload, its folder, its command line and its pids. |
| `s` | Sort by CPU or by memory. |
| `?` | Show the keys. |

The view only reads. It changes no process, container or queue record.

### One sample for scripts and agents

`hogtop --once` prints one sample as text and exits. When stdout is not a terminal, the text is 100 columns wide.

`hogtop --once --json` prints the same sample as one JSON document:

```sh
hogtop --once --json | jq '.sessions[] | {kind, worktree_name, cpu_percent}'
```

Numbers are raw, with the unit in the field name, such as `resident_bytes`. `cpu_percent` is percent of one core, so a workload on four busy cores reads 400. A change that renames or removes a field raises `version`. The [JSON section of DESIGN.md](https://github.com/hahunavth/hogtop/blob/main/DESIGN.md#json) lists every field.

## The queue

Put `hogtop --` in front of a heavy command:

```sh
hogtop -- pnpm test
```

hogtop waits until the machine has room, then runs the command. The slot stays held until the last process of the command exits, even when the wrapper itself is killed.

### Budget and cost

The machine has a budget of points. The default budget is a quarter of the cores, and at least 1. Each command takes 1 point. Give a heavier command more:

```sh
hogtop --cost 2 -- cargo build
```

A command whose cost is above the budget takes the whole budget. To set another budget, set `HOGTOP_BUDGET` to a whole number above 0. The budget belongs to the machine, so when callers set different budgets, the smallest one among the live callers applies.

### Worker counts

hogtop tells the command how many cores its slot is worth. The count is the cores times the cost, divided by the budget, and at least 1. On 16 cores with the default budget of 4, a command with cost 1 gets 4.

| Variable | When hogtop sets it |
| --- | --- |
| `HOGTOP_CPUS` | Always. |
| `VITEST_MAX_WORKERS` | When the caller has not set it. |
| `CARGO_BUILD_JOBS` | When the caller has not set it. |
| `GOMAXPROCS` | When the caller has not set it. |

Environment variables pass through task runners such as `nx`, `pnpm` and `mise` to the test runner. For another tool, read `HOGTOP_CPUS` in its config.

### Order

Only the head of the line starts, and only when its whole cost fits. A small command never passes a large one at the head, so a large command never starves.

A command from you goes ahead of every waiting agent command. hogtop counts a command as yours when none of its ancestor processes is an agent. Agent commands keep first-come order among themselves.

### Waiting with a limit

An agent's shell tool stops a command after a timeout. Claude Code's Bash tool stops it after 2 minutes by default. Give the wait a limit below that timeout:

```sh
hogtop --max-wait 100 -- pnpm test
```

After 100 seconds, hogtop exits with code 75 and prints one line to stderr. The same command from the same session and folder keeps its place in the line for 10 minutes. Run it again to take that place back. While the caller is away, the kept place holds no one up.

### Nested calls

A `hogtop` call inside a running command starts at once and takes no points. A `hogtop -- pnpm test` whose script runs `hogtop -- vitest run` does not deadlock. hogtop marks the slot in `HOGTOP_HELD` and checks that the slot is really held. A call with a stale value, such as one from a tmux pane started inside a slot, prints a warning and waits in line.

### Signals

Ctrl-C reaches the command from the terminal as it would without hogtop. hogtop forwards SIGINT, SIGTERM and SIGHUP that were sent to hogtop alone. When a signal ends the command, hogtop frees the slot and ends with the same signal, so the shell sees 128 plus the signal number.

### Where the queue lives

The queue keeps its records in one folder. hogtop takes the first of these that applies:

- `HOGTOP_HOME`, when it is set.
- `$TMPDIR/hogtop` on macOS.
- `$XDG_RUNTIME_DIR/hogtop` on Linux.
- `/tmp/hogtop-<uid>` when that variable is not set.

hogtop creates the folder with mode 0700. It refuses a folder that is a symbolic link, that another user owns, or that is on a network file system. Calls share a budget only when they use the same folder.

### Exit codes

| Code | Meaning |
| --- | --- |
| The command's code | The command ran and exited. |
| 75 | `--max-wait` ran out. Run the same command again. |
| 125 | hogtop failed. Examples are a usage error, a bad `HOGTOP_BUDGET`, a refused queue folder, or the live view without a terminal. |
| 126 | The command cannot run. |
| 127 | The command is not found. |
| 128 + N | Signal N ended the command. |

`--help` and `--version` exit with 0.

## Use it with agents

Add this section to the `AGENTS.md` or `CLAUDE.md` of your project:

````markdown
## Heavy commands

Other agents share this machine. Run test suites, builds, type checks and
`docker compose up` through hogtop, so that they take turns:

```sh
hogtop --max-wait 100 -- pnpm test
```

- Exit code 75 means the machine was busy. Run the same command again from the
  same folder. It keeps its place in line for 10 minutes.
- Don't pass a worker count such as `--maxWorkers`. hogtop sets
  `VITEST_MAX_WORKERS`, `CARGO_BUILD_JOBS`, `GOMAXPROCS` and `HOGTOP_CPUS` to
  fit the slot.
- `hogtop --once --json` shows what runs on the machine and which agent started it.
````

Use a `--max-wait` below the shell timeout of your agent. `hogtop init` comes in v0.2. It will print this setup, with agent hooks, for the agents it finds on the machine.

## How it works

Each running and each waiting command has a record file in the queue folder, and its process holds an exclusive `flock` on that file. The lock is the record's liveness, so a crashed caller leaves a record that the next caller removes. A short lock on `state.lock` makes each read-decide-write pass take its turn. The wrapper passes its lock to the command, and every child inherits it, so the kernel frees the slot only after the last process exits. A TLA+ model in [`formal/queue/`](https://github.com/hahunavth/hogtop/tree/main/formal/queue) checks the budget, the line order and the record ownership. [DESIGN.md](https://github.com/hahunavth/hogtop/blob/main/DESIGN.md) explains each decision.

The view reads the process table through `sysinfo` and the Docker Engine API over its Unix socket. It needs no `docker` CLI. A process belongs to its nearest ancestor that is an agent, and a Compose stack belongs to the git worktree of its `com.docker.compose.project.working_dir` label.

## Similar tools

Other tools queue heavy commands for agents. They differ in approach:

| Tool | Approach |
| --- | --- |
| [block/agent-task-queue](https://github.com/block/agent-task-queue) | An MCP server and a `tq` CLI with FIFO queues. The command runs in the server, and its output goes to a log file. |
| [mokevnin/heavy](https://github.com/mokevnin/heavy) | A counting semaphore with one `flock` file per slot. The kernel picks who gets a free slot, so there is no order. A nested call runs at once. |
| [mcclowes/turnstile](https://github.com/mcclowes/turnstile) | PATH shims and a daemon. It is memory-aware and runs on macOS 26 only. |
| [vannt-dev/calmrun](https://github.com/vannt-dev/calmrun) | A wrapper with budget points, worker hints added as command flags, a memory gate, leases and agent hooks. |
| [takuyaabe11/switchyard](https://github.com/takuyaabe11/switchyard) | A Claude Code plugin with CPU shares, named locks and a measure class. |

hogtop starts from the view. A queue helps only when every agent sends its commands through it, and agents don't always do that. The view marks every heavy command that skipped the queue, so you can see whether the agents use it. In the queue, hogtop passes worker counts as environment variables, keeps a place in line after a timeout, and puts your commands ahead of the agents'.

## Platform support

hogtop runs on macOS and Linux. Prebuilt binaries cover macOS on Apple silicon and Intel, and Linux on x86_64 and arm64. The Linux binaries link musl statically, so one binary runs on any distribution. Windows support comes in v0.2.

## Limits

- **A stopped head holds the line.** A command at the head of the line that is stopped with Ctrl-Z, `SIGSTOP` or a debugger keeps its place. Every call behind it waits until it resumes or ends, even when the budget has room.
- **The queue sees only the commands sent through it.** Look for `skipped queue` in the view.
- **An agent that hogtop does not know counts as you.** Its commands go ahead of the known agents' commands in the line.
- **`docker compose up -d` frees its slot when it returns.** The containers keep running outside the budget. A hold that lasts while a stack runs comes in v0.2.
- **The budget counts points, not memory.** A memory and swap gate comes in v0.2.
- **Rows don't add up to the header.** On macOS, container CPU and memory are also counted in the Docker VM's process, which is part of the unowned row.
- **A changed temp folder splits the queue.** A tool that changes `TMPDIR` on macOS or `XDG_RUNTIME_DIR` on Linux for its commands gives them a different queue folder. Set `HOGTOP_HOME` to one folder for every caller.

## Contributing

[DESIGN.md](https://github.com/hahunavth/hogtop/blob/main/DESIGN.md) is the spec. Read [CONTRIBUTING.md](https://github.com/hahunavth/hogtop/blob/main/CONTRIBUTING.md) for the build, the tests and the commit format. Report a vulnerability as [SECURITY.md](https://github.com/hahunavth/hogtop/blob/main/SECURITY.md) describes. The [code of conduct](https://github.com/hahunavth/hogtop/blob/main/CODE_OF_CONDUCT.md) applies to everyone who takes part.

## License

hogtop is licensed under the [Apache License 2.0](https://github.com/hahunavth/hogtop/blob/main/LICENSE).
