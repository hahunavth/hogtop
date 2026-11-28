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

- The view assigns each process and each container to exactly one owner, or it marks the process or container as unowned.
- The queue never admits more than its budget. The default budget is a quarter of the cores, and `HOGTOP_BUDGET` sets another one. The budget belongs to the machine, so when callers set different budgets, the smallest one among the live callers applies. A value of `HOGTOP_BUDGET` that is not a whole number above 0 is a failure of hogtop, with exit 125, from the view and the wrapper alike.
- A slot stays held until every process of the command has exited. The command's processes inherit the lock file, so the kernel frees the slot only after the last of them exits, including after a `kill -9`. heavy 0.1.2 fails this check. In a test on 2026-11-28, a killed wrapper freed its slot at once while the job kept running outside the cap.
- A `hogtop` call inside a held slot runs at once, so a nested call never deadlocks.
- A wait that reaches `--max-wait` exits with code 75 and keeps its place in the line for 10 minutes.
- A command from a person goes ahead of every waiting agent command. A command is from a person when no agent process is among its ancestors. Agent commands keep first-come order among themselves.

## Data model

The view and the queue share one model. Each sample of the machine builds the model again.

```
Machine     cores (performance, efficiency), CPU use of the whole machine,
            memory, swap
Owner       agent session (optional) + worktree (optional)
AgentSession  pid and start time of the nearest agent ancestor process,
              kind (claude, codex, opencode, gemini, cursor-agent, ...)
Worktree    git top-level folder of a process cwd or of a Compose working_dir
Workload    the processes and containers of one command or one Compose project,
              with one Owner and one label (vitest, playwright, cargo, compose:<project>);
              a command also names the hogtop call it runs under, if any
Sample      CPU, resident memory, and process count of one Workload at one time
Snapshot    the Machine, the Docker engine (its socket and VM limits, or why
              it was not reached), every Workload, one share per agent session
              for its processes outside workloads, and one unowned share with
              no owner
Holder      ticket, pool, budget points, the caller's budget, pid of the wrapper,
              Owner, label, since, liveness rule
Waiter      ticket, pool, points, the caller's budget, Owner, place in line, since
              (the Owner decides the class: person or agent)
```

The liveness rule of a Holder is one of these:

- The holder process is alive. The `flock` on its record file proves it.
- A given pid is alive. This is the rule for `hold --while <pid>`.
- The Compose project has at least one running container. This is the rule for `hold --compose <project>`.

Owner resolution uses two facts that were checked on the machine above:

- A process belongs to the agent session of its nearest ancestor that is an agent process. One observed chain was `yes`, `zsh`, `claude`, `zsh`, `login`, and the orchestrator app.
- A Compose container carries the label `com.docker.compose.project.working_dir`. The git top-level folder of that path is the worktree.

## Queue mechanics

Two shapes were considered.

| Shape | Cost above 1 point | Order and priority | Kept place after exit 75 |
| --- | --- | --- | --- |
| One lock file per slot, as in heavy | Two jobs that each need 2 points can each take 1 and wait forever | No order, because the kernel decides who gets a free lock | Not possible, because nothing outlives the process |
| Records of the line plus one liveness lock per holder and per waiter | One decision admits the whole cost | The records hold the line | The waiter record stays |

hogtop uses the second shape, with one file per record.

- Each holder and each waiter has a record file, `live/<ticket>.json`, and keeps an exclusive `flock` on it while its process lives. The file holds the record, and its lock is the record's liveness. Another process tests liveness with a non-blocking `flock` on that file. If the lock succeeds, the owner of the file is gone, and the record is removed.
- One file per record keeps damage local. With one state file for the whole line, an empty or unreadable file fails every call until someone deletes it, and deleting it forgets the running jobs, so the budget can be overrun. A record file that cannot be read costs only that record. The pass that finds it removes it and prints a warning. The ticket counter needs no file either. The next ticket is one more than the highest ticket on disk.
- A ticket can be handed out again after a pass removes the highest record, so a pass checks that the file at its ticket is the one this process locked, the same device and inode, before it acts on the record. A waiter whose record was removed or replaced ends with exit 125 and `the queue lost ticket <n>: its record was removed or damaged; run the command again`, because the place its lock kept is gone. Without the check, the reused ticket would give one call's record to another.
- A process locks `state.lock` with `flock` for each read-decide-write pass, so passes take turns. The lock is held only for the pass.
- A record is written to a temporary file, which is locked, synced and then renamed over the record file. A record never shows half written, and never shows unlocked while its process lives.
- Only the waiter's own process turns its record into a holder record, because only that process can keep the lock on the new file. A pass removes the dead records it finds, unless the pass sees that its own record is gone or replaced: that call ends with exit 125 before it decides anything, and the dead records stay for the next pass.
- The wrapper passes its holder lock to the command without close-on-exec. Every child inherits the lock, so the holder stays alive until the last process of the command exits.
- Admission is a pure function from the records, the live set, and the time to a list of decisions. Waiters are ordered by class first, person before agent, and then by ticket, which counts arrivals. A wall clock that steps back cannot move a new arrival ahead. Only the head of the line is admitted, and it is admitted only when its full cost fits. Small jobs never pass a large job at the head, so a large job cannot starve.
- A waiter polls the records. A waiter whose turn comes with the next slot that frees polls every 20 ms, so a slot passes on quickly. Each full budget of points waiting ahead of it doubles its pause, up to 250 ms, so a long line does not keep `state.lock` busy.
- A head that is stopped (Ctrl-Z, `SIGSTOP`, a debugger) keeps its place and its lock, but it cannot poll while it is stopped. Every call behind it waits until that call is resumed or ended, even when the budget has room. That is the cost of admitting only the head.
- A waiter that reaches `--max-wait` marks its record kept until 10 minutes from then, unlocks it, and exits with 75. A kept record is an unlocked file whose kept-until time is still in the future. A later call with the same owner, folder, and command takes that record back, along with its place in the line. The caller does not pass a ticket.
- A kept record holds no one up while its caller is away. Admission skips it, and it keeps only its ticket.
- Each record stores the budget of its caller. A pass admits against the smallest budget among the live records and the caller, so a caller with a larger `HOGTOP_BUDGET` cannot admit past a smaller one. The default can differ between callers too, because the core count follows CPU affinity and cgroups.
- A cost above the budget takes the whole budget. Otherwise the job could never be admitted, and it would block the line forever.
- `HOGTOP_HELD` in the environment marks a nested call, which runs at once and takes nothing. Its value is `<ticket>:<fd>`, the descriptor of the slot's locked record file that every process of the command inherits. A nested call checks that the descriptor is open on that record file, the same device and inode. The variable can outlive its slot, as in a tmux pane started from inside one. A call whose value fails the check prints one warning line and waits in line like any other.
- The records live in `$HOGTOP_HOME`, or by default in a per-user folder on a local file system. hogtop creates the folder with mode 0700, and refuses one that is a symbolic link or that another user owns, so a link planted at a shared path such as `/tmp/hogtop-<uid>` cannot lead the queue into someone else's folder. It also refuses a folder on a network file system (NFS, SMB, AFP, WebDAV): `flock` there does not see the locks of other machines, and on some it is emulated or fails, so the budget could be overrun.
- A ticket names one holder or waiter record and its file in `live/`. A waiter record also stores its folder and its command, so a later call can match a kept place.
- A pool is a named budget. v0.1 has one pool, `default`.
- `hogtop -- <command>` exits with the command's exit code, with 75 when `--max-wait` ran out, and with 125 when hogtop itself failed. As with `env` and `timeout`, it exits with 127 when the command is not found and with 126 when the command cannot run.
- When a signal ends the command, hogtop frees the slot and ends itself with the same signal, as `timeout` does. A shell then reads 128 plus the signal number, and a shell loop around hogtop stops on Ctrl-C, as it would around the command alone.
- The wrapper forwards SIGINT, SIGTERM, and SIGHUP that were sent to hogtop alone. A terminal sends Ctrl-C to its whole foreground process group, so the command already has that one, and a second copy would read as "quit now" to Vitest, Playwright and Compose. Linux marks a signal from `kill()` in `si_code`. macOS does not, so there hogtop forwards SIGINT and SIGHUP only while the command is outside the terminal's foreground process group, and SIGTERM always.

## Observation

Two shapes were considered.

| Shape | Cost per sample | Dependencies |
| --- | --- | --- |
| Run `ps`, `lsof`, and `docker` and parse their output | `lsof` alone takes seconds on a busy machine | The docker CLI |
| Read the process table through `sysinfo`, and call the Docker Engine API over its Unix socket | One pass over the process table | None at run time |

hogtop uses the second shape.

- The agent of a process is the nearest ancestor whose executable name is in a table of agent kinds. The table is data, so a new agent is one row.
- The name of a process is the file name of its `argv[0]`, not of its executable. A multi-call binary keeps its executable: Claude Code runs its bundled grep as the `claude` executable with `argv[0]` set to `ugrep`, and that grep is not an agent. When an interpreter runs a script, the script's file name counts too, so `node /usr/local/bin/codex` is a Codex session.
- A parent counts only when it started no later than its child. A pid that was reused after its process died therefore adopts no older process.
- The worktree of a process is the nearest folder at or above its cwd that has a `.git` file or folder. Results are cached by folder.
- The Docker socket comes from `DOCKER_HOST`, then from the current Docker context, then from `/var/run/docker.sock`, which the Docker CLI's `default` context uses, then from the sockets OrbStack and Docker Desktop keep in the home folder. An endpoint that is not a Unix socket, such as `tcp://` or `ssh://`, is skipped, because hogtop observes this machine. The current context is the one `DOCKER_CONTEXT` names, else `currentContext` in `config.json`, in the Docker CLI's order. hogtop uses the first candidate that accepts a connection, not the first that exists, because an engine that stopped can leave its socket file behind.
- A Workload is the process tree under the topmost heavy command below an agent, or the containers of one Compose project. A process that matches no heavy command counts toward its agent session, or toward the unowned share when it has no agent ancestor.
- A command workload names the `hogtop -- <cmd>` call it runs under: the outermost process between its root and its agent whose `argv[0]` file name is `hogtop` and whose arguments contain `--`. A nested call runs inside the outer call's slot, so the outer call is the one a queue holder records, and the view can join the two by pid. A command under no such call skipped the queue, and the view marks it. hogtop itself is never a heavy command, so `node .../hogtop -- vitest run` is no workload of its own.
- With native Docker or Podman on Linux, a container's processes are host processes below its runtime shim, `containerd-shim-runc-v2` or `conmon`. A process with a shim among its ancestors belongs to the container that shim runs, whose stats already count it, so the process pass skips it and a test runner inside a container is no workload of its own. The shim names its container in its arguments (`-id`, `-c`). When the engine's list lacks that container, as for a Podman container while hogtop reads Docker, or when no engine answered, the process stays in the process pass, so it is still counted once. The shims are a table, like the agents.
- A Compose project is up since its earliest running container's `State.StartedAt`. `Created` stays at the first `up`, so a stack that restarted would look older than it is. hogtop inspects a container once and keeps its start while it stays in the list. When the container's CPU counter goes below its previous read, the container restarted between the two reads, by `docker restart` or a crash loop, so hogtop inspects it again.
- A slow engine never stalls the view for long. A connect gives up after 250 ms, each request ends 1 s after it starts however slowly its bytes come, and one read of the engine (the info, the list, and each container's stats and inspect) ends after 3 s. A read that runs out of time fails, and hogtop leaves the engine alone for 30 s, so a frozen engine costs one bounded wait instead of one on every tick.
- A container's CPU percent comes from two one-shot stats reads, because a one-shot read has no previous CPU counter. The time between them is the difference of the two bodies' `read` timestamps, not of the times the responses arrived, so a slow answer does not dilute the percent. An engine that ignores `one-shot` sends its own previous reading as `precpu_stats` at `preread`, and that reading counts when hogtop has no earlier one. A container's memory leaves out the inactive page cache, as `docker stats` does.
- On macOS, the containers' CPU and memory are also part of the Docker VM's process, which is in the unowned share. Each process and container still belongs to exactly one owner, but CPU and memory totals across the two overlap, so the header takes the machine's global CPU use instead of a sum.

## Code layout

One crate builds the binary, and its library holds every module so tests can reach them.

```
src/model.rs     the types of the data model, shared by every module
src/machine.rs   cores, memory, swap
src/observe/     process table, owner resolution, Docker, workload grouping
src/queue/       record files, locks, the admission function
src/run.rs       the wrapper: worker variables, spawn, signals, exit code
src/view/        the live view and --once output
src/cli.rs       argument parsing
```

## Commands

```
hogtop                                live view
hogtop --once [--json]                one sample, for agents and scripts
hogtop -- <command>                   wait for room, run, free the slot
hogtop --cost 2 -- <command>          take 2 budget points
hogtop --max-wait 100 -- <command>    give up after 100 s with exit 75, keep the place
hogtop hold --while <pid>             hold a slot while a process lives (v0.2)
hogtop hold --compose <project>       hold a slot while a Compose project runs (v0.2)
hogtop init                           print setup for the agents found on this machine (v0.2)
```

`hogtop -- <command>` gives the command a worker count through the variables its tools read: `HOGTOP_CPUS`, `VITEST_MAX_WORKERS`, `CARGO_BUILD_JOBS`, and `GOMAXPROCS`. hogtop always sets `HOGTOP_CPUS`, since it is hogtop's own answer for this slot. It sets each of the others only when the caller has not set it. Environment variables pass through task runners such as `nx`, `pnpm`, and `mise` to the test runner. calmrun 0.6.0 appends `--maxWorkers` instead, so in a test it gave no hint to any command that ran Vitest through `nx`.

`hogtop -- <command>` exits with the code of the command. Its own codes are 75 when `--max-wait` ran out and 125 when hogtop itself failed, so neither reads as a failure of the command. A usage error such as `--max-wait 1m` is a failure of hogtop and exits with 125. `--help` and `--version` exit with 0. On exit 75, hogtop prints one line to stderr with how long it waited and until when the same command keeps its place in the line.

`hogtop -- true` adds less than 20 ms. In the same test, the median was 118 ms for calmrun and 9 ms for heavy. Agents call the wrapper on every heavy command, so the overhead adds up.

## View

The live screen (`hogtop`), `--once` and `--once --json` render one view model. `view::model::build` is a pure function from the observed `Snapshot`, the queue's line, the time, the 1-minute load, the budget a call from this shell would bring, the sort, and the average CPU of each Compose stack so far. The rules below live in that function, so the three outputs cannot disagree, and the tests reach the rules without a terminal.

```
hogtop · 10 cores · load 49 · CPU 62% · mem 21.8/24G · swap 7.6/9.2G
docker: OrbStack, 17 containers · queue: 1/2 points, 1 waiting

SESSION / WORK                        CPU   MEM  AGE  NOTE
claude 4167  app-a                   221%  130M
claude 33006  app-b                  213%  2.3G
  vitest (10)                        211%  2.2G   4m  skipped queue
                                                      9 workers
  other processes (6)                  2%  100M
you                                   40%  1.1G
  playwright (2) · app-c              40%  1.1G   1m  skipped queue
compose stacks
  demo · app-a                         0%   39M  21h  idle, up 21h
+12 quiet sessions                     2%  410M
unowned (670 processes)              143%  7.6G

QUEUE             WORKTREE          COMMAND             PTS    WAIT
running  codex    app-d             cargo                 1     12s
next     you      app-e             pnpm build            1      8s

q quit  ctrl-c quit  ↑↓ select  enter details  s sort: cpu  ? help
```

- **Header.** Line 1 has the core count, the 1-minute load average, the CPU of the whole machine, and memory and swap, used of total. The CPU comes from the machine's global CPU use over the sample window, not from the rows. Line 2 has the Docker engine, named from its socket's path, and its container count, or why it was not reached. Then the queue: points held of the budget, and how many callers wait, or `busy` when another process held the lock. The budget is the smallest among the live records and this shell's own.
- **Sessions.** One row per agent session: kind, pid, and worktree, with the session's totals. Its heavy workloads are indented below it, each with its process count, then, when it has workloads, one `other processes (N)` row for the rest of its processes. Sessions are sorted, and so are the workloads inside a session.
- **You.** Heavy workloads with no agent ancestor form a group named `you`. The person's other processes stay in `unowned`.
- **Worktree names.** A worktree shows its folder name, or `parent/name` when another worktree on the screen has the same folder name. A workload in another worktree than its session's shows its own after a `·`.
- **Compose stacks** are a group of their own, one row per project: the project and its worktree.
- **Quiet sessions.** Every session, and the `you` group, folds into one `+N quiet sessions` row with its totals when its CPU and each of its workloads is under `QUIET_CPU_PERCENT` (1% of one core). A note does not keep an idle session out of the row.
- **Unowned** is the last row of the table, with its process count. The CPU of the rows does not add up to the header's: on macOS the containers' CPU is also inside the Docker VM's process, so a sum counts it twice. Memory does not either: the header's used memory also holds the kernel and its caches, and on macOS the containers' memory is also inside the Docker VM's process.
- **Sorting.** By CPU, or by resident memory after `s`.

### Notes

The NOTE column holds words, never symbols, so it needs no legend. A row with several notes puts each on its own line. Only notes are coloured, and only on a terminal without `NO_COLOR`; every other cell keeps the terminal's colours.

| Note | When | Colour |
| --- | --- | --- |
| `skipped queue` | A heavy command under no `hogtop -- <cmd>` call (`via` is `None`). | red |
| `queued` | A heavy command under a `hogtop -- <cmd>` call. The details pane joins `via` to the queue holder with that pid and shows its ticket, points and time held. | none |
| `idle, up <age>` | A Compose stack under `IDLE_CPU_PERCENT` (1% of one core). The live view averages the stack's CPU over the ticks it has seen since the stack last started; `--once` has one sample. hogtop keeps no history across runs, so it never says how long a stack has been idle, only how long it has been up. | yellow |
| `<N> workers` | A heavy command with more than half the cores' worth of workers. `N` counts the processes besides the command's root. Compose stacks get no workers note: a database's processes are not workers. | yellow |

### Width

`--once` takes the terminal's width, or 100 columns when stdout is not a terminal. Below `AGE_FROM_WIDTH` (80 columns) the AGE column goes, and below `MEM_FROM_WIDTH` (70) MEM goes too. A name too long for its column ends in `…`. No line is wider than the screen, measured in terminal cells, and no row wraps. A control character in a name, an argument or a path shows as `�` before the layout, so it cannot move the cursor or break a column; JSON keeps the raw string.

### Queue panel

Holders come first as `running`, then waiters in the order admission takes them, person before agent and then by ticket, the first one as `next`, then kept places as `kept`, with the time left before each expires. The columns are the state, `you` or the agent's kind, the worktree, the command (a holder's record keeps only the tool's name), the points, and the time waited or run. The panel is hidden when nothing is held, waiting or kept.

The view only reads the queue. `queue::read_line` takes `state.lock` shared, only while it reads the records, so no pass runs meanwhile, and it writes no file. The lock is tried without blocking, and retried three times with 5 ms pauses. A held lock then costs a tick only a few milliseconds. The queue is left unread and the header says `queue: busy`. Before reading, the view makes the same folder checks a pass makes, which only read: not a symbolic link, owned by this user, on a local file system. Dead and damaged records stay for the next pass to remove, and a queue folder that no call has made is not created.

### Keys

| Key | Does |
| --- | --- |
| `q`, Esc | Quit. Esc first closes an open pane. |
| Ctrl-C | Quit, from any pane. |
| ↑ ↓, `j` `k` | Select a row. |
| Enter | Open or close the details of the selected row: the process chain from the agent down to the workload's root (`claude → zsh → pnpm → nx → vitest`), its cwd and command line, the member pids or containers, and the queue holder of a queued workload. |
| `s` | Sort by CPU or by memory. |
| `?` | Help. |

Nothing in v0.1 changes the machine.

### Live loop

The live view samples with `observe::Observer` once a second. The first sample waits `SAMPLE_WINDOW`, the later ones use the second since the last. A key redraws at once, and so does a resize. The terminal is restored on quit, on an error, and on a panic. A signal thread waits for SIGINT, SIGTERM and SIGHUP; it restores the terminal and ends the process with that signal, so a closed terminal does not leave the view running. A failure between turning on raw mode and entering the alternate screen restores the terminal too. Without a terminal, `hogtop` exits 125 and points to `--once`. On a 10-core Mac with 741 processes and 2 to 4 containers, at a load between 32 and 65, the live view used 1.4% and 1.6% of one core in two 60-second runs.

### JSON

`hogtop --once --json` prints one document. Numbers are raw, with units in the field names. A change that renames or removes a field raises `version`.

| Field | Meaning |
| --- | --- |
| `version` | `1`. |
| `at_unix_ms` | When the sample was taken. |
| `machine` | `cores`, `load_1m`, `cpu_percent_of_machine`, `memory_used_bytes`, `memory_total_bytes`, `swap_used_bytes`, `swap_total_bytes`. |
| `docker` | `reached`. When true, `engine`, `socket` and `containers`; when false, `reason`. |
| `queue` | `read`. When true, `used_points`, `budget_points`, `waiting` and `rows`; when false, `reason`, and `busy` (true when another process held `state.lock`). |
| `queue.rows[]` | `state` (`running`, `next`, `waiting`, `kept`), `ticket`, `class` (`person`, `agent`), `agent_kind`, `worktree`, `worktree_name`, `command`, `cwd` (null for a holder), `points`, `since_unix_ms`, `elapsed_seconds` (waited or run), `kept_until_unix_ms`. |
| `sessions[]` | The rows of the session tree, sorted by CPU, quiet sessions left out. `kind` (an agent kind, or `you`), `pid` (null for `you`), `worktree`, `worktree_name`, `cpu_percent`, `resident_bytes`, `processes`, `workloads`, and `other` (`cpu_percent`, `resident_bytes`, `processes`, or null). |
| `sessions[].workloads[]` | `label`, `worktree`, `worktree_name`, `cpu_percent`, `resident_bytes`, `processes`, `age_seconds`, `notes`, `via_pid`, `holder` (`ticket`, `points`, `held_since_unix_ms`, or null), `pids`. |
| `stacks[]` | `project`, `worktree`, `worktree_name`, `cpu_percent`, `resident_bytes`, `processes`, `age_seconds`, `notes`, `containers` (ids). |
| `notes[]` | `{"note": "skipped-queue"}`, `{"note": "queued"}`, `{"note": "idle", "up_seconds": N}`, `{"note": "workers", "workers": N}`. |
| `quiet` | `sessions`, `cpu_percent`, `resident_bytes`, `processes`. |
| `unowned` | `cpu_percent`, `resident_bytes`, `processes`. |

`cpu_percent` is percent of one core, so a workload on four busy cores reads 400. `cpu_percent_of_machine` is the machine's global CPU use over the sample window, in percent of all cores.

## Scope of v0.1

v0.1 has the view and a plain queue.

- **In v0.1.**
  - [x] The live view, `--once` and `--once --json` on macOS and Linux.
  - [x] Owners for Claude Code, Codex, opencode, Gemini CLI, and Cursor agent sessions, for worktrees, and for Compose projects.
  - [x] The view marks idle stacks, work that skipped the queue, and runs with many workers.
  - [x] `hogtop -- <command>` with budget points, nesting, `--max-wait`, worker variables, and priority for a person's commands.
  - [x] The view only reads.
- **In v0.2.** `hold --while` and `hold --compose`, a memory and swap gate, `hogtop init` with agent hooks, a key in the view that stops an idle Compose stack after the person confirms, and Windows.
- **Later.** A measure class that waits for an empty machine.

v0.1.0 is published to crates.io and npm, with GitHub Releases and the Homebrew tap.

## Implementation choices

- **Rust.** The queue relies on `flock`, which frees a lock when the holder dies, and Node has no `flock`. Rust also gives one binary for each platform.
- **Processes** come from the `sysinfo` crate, which reads the cwd of each process on macOS and Linux.
- **Containers** come from the Docker Engine API over its socket. The docker CLI is not required to run hogtop. The live Compose test needs the docker CLI with the `compose` plugin.
- **The view** uses `ratatui`.
- **Releases** use `cargo-dist` for the GitHub Release, the shell installer, the Homebrew formula, and the npm package `hogtop`, so `npx hogtop` works. Linux builds link musl statically, so one archive runs on any distribution. The crate also publishes to crates.io. Windows is not in v0.1, so there is no PowerShell installer. release-please writes the changelog and opens the release pull request, and the maintainer tags the merged commit.
- **License.** Apache-2.0.

## How we prove it

- `tests/queue_race.rs` starts 50 jobs on 2 slots and checks that the overlap never exceeds 2. It also kills a holder with `kill -9` and checks that a nested call runs at once.
- Owner resolution has tests on recorded process trees and container lists. They run without Docker.
- `tests/observe_docker_live.rs` starts a two-container Compose project on a real engine and checks that the project is one workload under the fixture's worktree. On Linux it also checks that no container process lands in a workload, a session, or the unowned share. It is ignored by default, so a machine without Docker stays green, and runs with `--ignored`. CI runs it on `ubuntu-latest`.
- The view's rules have tests on a fixture snapshot and queue line, with no terminal: `tests/view_model.rs` for the model, `tests/view_text.rs` for the text at 100 and 60 columns, and `tests/view_live.rs` for the keys, driven through the event loop with a test backend. `tests/view_once.rs` runs `hogtop --once` and `--once --json` as processes, next to a real holder and waiter, and checks that the queue folder is left as it was.
- `bench/` replays the measurement above with three agent sessions that start test suites together, with and without hogtop. Plain mode starts each suite with one worker per core minus one. Hogtop mode runs each suite behind `hogtop --cost 1`. The default budget decides how many sessions run at once, and `HOGTOP_CPUS` sets each suite's workers. Each worker fills a block of random data and reads it again during the work, so every page is touched. The runner sizes the block from available memory, measured before the release build, so a default run keeps plain mode at about 80% of available memory. `--past-memory` sizes plain mode to 125% of available memory instead, which runs into swap as in the measurement above. It reports each session's wall time by finish order, the peak number of suite workers that ran at once, the memory the suites hold at that peak (the peak worker count times the block size), and the rise in system-wide swap above its value just before the run. The swap rise is the one machine-wide number. A run that reaches its per-run timeout, 900 s by default, is stopped and reported as timed out. For CPU-only work the queue can make the run longer while it lowers the memory the suites hold and the swap rise, and keeps each session's time predictable.
- `formal/queue/` holds a TLA+ model of the queue. TLC checks that the live points fit every live holder's budget, that a new ticket is above every ticket on disk, that a pass which acts on its own record sweeps dead and damaged records, that only the head of the line becomes a holder, that a holder holds the record file it locked, that a live call's record is rewritten only by that call, and that every waiter that stays is admitted. Each rule has a break config that must fail. Run `formal/queue/check.sh`; it caches a pinned `tla2tools.jar` outside the repository.
