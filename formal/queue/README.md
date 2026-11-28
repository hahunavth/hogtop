# The queue model

`queue.tla` is a TLA+ model of the queue in `src/queue/` and the wrapper in `src/run.rs`. TLC explores every interleaving of the actions below for the calls each config lists. It runs without Docker and without building the crate.

## What the check proves

- The live points fit the budget of every live holder (`EveryHolderBudget`). This property is over records, not running processes: a holder whose record is damaged stops counting, as DESIGN.md accepts.
- A holder whose cost is above every budget is the only holder (`OversizeAlone`).
- A new ticket is above every ticket on disk at the join (`TicketOrder`).
- After a pass that acts on its own record, no dead or damaged record is left, and no kept place has expired (`Swept`). A pass that finds its own record gone returns before admission, so it sweeps only what its read removed.
- A call that becomes a holder had no live waiter ahead of it in line order (`HeadFirst`), and no live waiter of its own class with a lower ticket (`FirstCome`).
- A call becomes a holder only under a record it wrote itself, never under a record another call wrote on the same ticket (`OwnAdmission`).
- A live call keeps its record: the record at its ticket changes only when it is damaged, or when that same call rewrites it (`OwnRecord`).
- A waiter that stays a waiter is admitted (`Liveness`), when every call polls and every command exits.

## Run it

```sh
formal/queue/check.sh
```

The default run hashes the files in `sync.sha256`, then runs three passing configs and eleven break configs. It fails when a passing config fails, or when a break does not fail with its recorded message. Each run writes the TLC state and log of a config to a temporary folder, and deletes the folder when every config passes. A failed run keeps it and prints the path.

```sh
formal/queue/check.sh --check-sync   # compare the code with sync.sha256
formal/queue/check.sh --write-sync   # record the current hashes and commit
```

`check.sh` downloads `tla2tools.jar` v1.7.4 into `${XDG_CACHE_HOME:-$HOME/.cache}/hogtop-formal/` and verifies its sha256. The jar never enters the repository. The script runs `java -version` and uses the `java` it finds, and falls back to `mise exec java@21 -- java`.

## Bounds

- `queue.cfg` checks safety on three calls: one person, two agents. Calls 1 and 2 cost one point each and can hold together. Call 3 has the smaller budget and a cost above every budget. Tickets run 0 to 2, time runs 0 to 3, and a kept place lasts 2 time units.
- `queue-live.cfg` checks liveness on two calls, one person and one agent, with one time step and tickets 0 to 1. A fairness check over three calls takes much longer.
- `queue-reuse.cfg` checks the ticket-reuse scenario on four calls, which is the smallest count that reaches it: one holder, two waiters, and a fourth call that joins on a ticket a waiter still owns. Time stands still and no place is kept. The run takes about half a minute.
- The request key stands for the owner, folder and command that a kept place matches.
- Liveness runs two calls that each join once and never rejoin. It shows that a waiter which keeps polling is admitted. It does not show that a caller that gives up and joins again takes its kept place, and it does not run the four-call ticket-reuse scenario.

## The actions and the code

| Action | Code |
| --- | --- |
| `Join` | `Queue::join` in `src/queue/mod.rs` takes `state.lock`, reads the line, writes the record and runs one pass; `Snapshot::next_ticket` in `src/queue/home.rs` gives the ticket |
| `Poll` | `Queue::poll` in `src/queue/mod.rs` runs one pass |
| `GiveUp` | `Queue::give_up` in `src/queue/mod.rs` runs a last pass, then writes `WaitState::Kept { until }` |
| `SpawnChild` | `run` in `src/run.rs` passes the record lock to the command with `fcntl_setfd` |
| `ChildExits`, `CommandDone` | `run` in `src/run.rs` waits for the command and drops the place |
| `Crash` | the kernel drops every lock of the call, and `read_record` in `src/queue/home.rs` finds the record unlocked |
| `Damage` | `Locked::read` in `src/queue/home.rs` removes a record it cannot read |
| `Ours` | `Home::holds_file` compares the record file with the locked one by device and inode; `Queue::pass` acts only on that record |
| `Tick` | the clock, `--max-wait` and `KEEP_PLACE_FOR` |
| every pass | `admit` in `src/queue/admission.rs` decides which records to drop and which to admit |

A pass that finds its own record gone returns before `admit`, so it drops only the damaged records that its read removed, and dead records stay for the next pass.

`Line` and `read_line` in `src/queue/mod.rs` only read the queue. They write no file, and the model does not cover them.

## The break configs

Each break removes one rule of the model. A break that passes means the property stopped guarding the rule.

| Config | Rule it removes | Property that fails |
| --- | --- | --- |
| `no-cost-check` | a pass admits the head without checking that its cost fits | `EveryHolderBudget` |
| `skip-smallest` | a pass admits against the caller's budget instead of the smallest live one | `EveryHolderBudget` |
| `ignore-holder-budget` | a pass takes its budget from the waiters and the caller, not from the live holders too | `EveryHolderBudget` |
| `oversize-company` | the same break, checked against its other harm: an oversize call shares the budget | `OversizeAlone` |
| `skip-head` | a pass that finds a head which does not fit takes the next waiter instead | `HeadFirst` |
| `prefix-admit` | a pass admits the longest fitting prefix, as the code did before the fix | `FirstCome` |
| `live-ticket` | the next ticket comes from the live records, not from the highest ticket on disk | `TicketOrder` |
| `keep-dead` | a pass drops no dead or damaged record | `Swept` |
| `ticket-only` | a place matches the record at its ticket by ticket only, as the code did before the fix | `OwnAdmission` |
| `give-up-by-ticket` | a pass writes its kept record at its ticket without checking that the record there is its own | `OwnRecord` |
| `no-poll-fairness` | a waiter's polls lose their fairness | `Liveness` |

## What the model leaves out

- Signals and their forwarding, worker variables, and the exit codes 125, 126 and 127.
- The record's JSON format. `Damage` stands for any record the reader cannot parse.
- The temporary file's lock, sync and rename. The model treats a write as one step.
- The poll pauses of 20 ms to 250 ms.
- Pool names, since v0.1 has one pool.
- `HOGTOP_HELD` and the nested call that skips the line.
- The folder checks for a symbolic link, another owner and a network file system.
- `hold` liveness, which arrives in v0.2.

## Keeping it in step

`sync.sha256` records the commit and the sha256 of the files the model describes. Run `formal/queue/check.sh --check-sync` before you trust the model. Move the sync commit forward with `--write-sync` only after you confirm that the model still describes the code.

A change to a covered file makes this check fail as STALE. It never reaches TLC: the model is hand-written, so a code change cannot break it. When the check reports a changed file, read `queue.tla` against the new code and rerun the configs.

## Where a break belongs

Add a break to `queue.tla` and a config under `breaks/`, then record the config and the message it must print in `check.sh`. A property without a break is a property nobody has seen fail.
