---
name: verify-queue
description: Checks the queue against its TLA+ model. Use after a change to src/queue/, src/run.rs, src/model.rs, tests/queue_race.rs, tests/queue_run.rs or formal/queue/, and whenever the request is to verify the queue.
---

# verify-queue

The model in `formal/queue/` describes the queue in `src/queue/` and the wrapper in `src/run.rs`. TLC checks it against every interleaving the configs reach.

## What it proves

- The live points fit the budget of every live holder, and the property is over records, not running processes.
- A holder whose cost is above every budget is the only holder.
- A new ticket is above every ticket on disk at the join.
- After a pass that acts on its own record, no dead or damaged record is left, and no kept place has expired.
- A call that becomes a holder had no live waiter ahead of it in line order, and none of its own class with a lower ticket.
- A call becomes a holder only under the record file it wrote and locked.
- A live call keeps its record: the record at its ticket changes only when it is damaged, or when that same call rewrites it.
- A waiter that stays a waiter is admitted, when every call polls and every command exits.

Safety runs three calls, with tickets 0 to 2 and time 0 to 3. Liveness runs two calls, with tickets 0 to 1 and one time step, and every call joins once. The four-call ticket-reuse check runs tickets 0 to 3 with time standing still, and takes about half a minute. A command has at most one child, and a kept place lasts 2 time units. The request key stands for the owner, folder and command that a kept place matches.

## Coverage

The model covers seven files.

- `src/queue/mod.rs`, `src/queue/admission.rs`, `src/queue/home.rs`
- `src/run.rs`
- `src/model.rs`
- `tests/queue_race.rs`, `tests/queue_run.rs`

The model follows `Queue::join`, `Queue::poll`, `Queue::give_up` and `Queue::pass` in `src/queue/mod.rs`, `admit` in `src/queue/admission.rs`, `Home::lock`, `Home::holds` and `Home::holds_file`, `Locked::read` and `read_record` in `src/queue/home.rs`, and `run` in `src/run.rs`. `Line` and `read_line` only read the queue, and the model does not cover them.

Those files and their sha256 are listed in `formal/queue/sync.sha256`, at sync commit `09a939c`. Run `formal/queue/check.sh --check-sync` first. It names every covered file that changed since the model was last read against the code. Move the sync commit forward with `--write-sync` only after you have confirmed that the model still describes the code. `DESIGN.md` is not hashed, so read its "Queue mechanics" section yourself.

A code change makes this check STALE. It cannot break TLC, because the model is hand-written. When the sync check names a file, read `queue.tla` against the new code and rerun the configs.

## How to run

```sh
formal/queue/check.sh              # hashes, three passing configs, eleven break configs
formal/queue/check.sh --check-sync
formal/queue/check.sh --write-sync
```

The script needs a `java` that runs, as `java -version` shows. Without one, it runs `mise exec java@21 -- java`. It downloads `tla2tools.jar` v1.7.4 into `${XDG_CACHE_HOME:-$HOME/.cache}/hogtop-formal/`, checks its sha256, and keeps the TLC state and logs in a temporary folder outside the repository. A passing run deletes that folder. A failing run keeps it and prints the path.

## Reading a result

Read every TLC result with the pstack `/statechart` skill. It gives the shortest path to each state that breaks a rule, which is the path to replay.

## A real bug or a modeling error

Replay the counterexample one action at a time against the code.

- The code takes the step: the model found a real bug. Do not change `src/`. Report the path, the code it reaches, and the property it breaks.
- The code cannot take the step, or the model leaves out a step the code takes: the model is wrong. Fix `queue.tla`, adjust `sync.sha256` if a covered file changed, and add or adjust a break config that would have caught the mistake.

A break config that passes is the same signal as an invariant that fails. It means a property lost its grip on a rule.

## The break configs

Each break removes one rule, and each must fail with its recorded message.

| Config | Expected message |
| --- | --- |
| `breaks/no-cost-check.cfg` | `Invariant EveryHolderBudget is violated.` |
| `breaks/skip-smallest.cfg` | `Invariant EveryHolderBudget is violated.` |
| `breaks/ignore-holder-budget.cfg` | `Invariant EveryHolderBudget is violated.` |
| `breaks/oversize-company.cfg` | `Invariant OversizeAlone is violated.` |
| `breaks/skip-head.cfg` | `Action property HeadFirst is violated.` |
| `breaks/prefix-admit.cfg` | `Action property FirstCome is violated.` |
| `breaks/live-ticket.cfg` | `Invariant TicketOrder is violated.` |
| `breaks/keep-dead.cfg` | `Invariant Swept is violated.` |
| `breaks/ticket-only.cfg` | `Action property OwnAdmission is violated.` |
| `breaks/give-up-by-ticket.cfg` | `Action property OwnRecord is violated.` |
| `breaks/no-poll-fairness.cfg` | `Temporal properties were violated.` |

TLC exits 0 when a run passes. It exits 12 for a violated invariant or action property, and 13 for a violated temporal property. `check.sh` reads the message, not only the exit code.

## What the model leaves out

Signals and their forwarding, worker variables, exit codes, the record's JSON format, the temporary file's lock, sync and rename, the poll pauses, pool names, `HOGTOP_HELD` and the nested call, the folder checks, `Line` and `read_line`, and `hold` liveness. A change to one of those has no model to update.
