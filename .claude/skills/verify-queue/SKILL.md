---
name: verify-queue
description: Checks the queue against its TLA+ model. Use after a change to src/queue/, src/run.rs, tests/queue_race.rs, tests/queue_run.rs or formal/queue/, and whenever the request is to verify the queue.
---

# verify-queue

The model in `formal/queue/` describes the queue in `src/queue/` and the wrapper in `src/run.rs`. TLC checks it against every interleaving the configs reach.

## What it proves

- Every live holder fits the budget in force when the newest holder was admitted, the smallest budget among the live records and the caller.
- A new ticket is above every ticket on disk at the join.
- After a pass, no dead or damaged record is left, and no kept place has expired.
- A call whose cost is above every budget holds the budget alone.
- A waiter that stays a waiter is admitted, when every call polls and every command exits.

Safety runs three calls, with tickets 0 to 3 and time 0 to 3. Liveness runs two calls, with tickets 0 to 2 and one time step. A command has at most one child, and a kept place lasts 2 time units. The request key stands for the owner, folder and command that a kept place matches.

## Coverage

The model covers seven files.

- `src/queue/mod.rs`, `src/queue/admission.rs`, `src/queue/home.rs`
- `src/run.rs`
- `src/model.rs`
- `tests/queue_race.rs`, `tests/queue_run.rs`

The model follows `Queue::join`, `Queue::poll`, `Queue::give_up` and `Queue::pass` in `src/queue/mod.rs`, `admit` in `src/queue/admission.rs`, `Home::lock`, `Home::holds` and `read_record` in `src/queue/home.rs`, and `run` in `src/run.rs`.

Those files and their sha256 are listed in `formal/queue/sync.sha256`, at sync commit `fe774cc`. Run `formal/queue/check.sh --check-sync` first. It names every covered file that changed since the model was last read against the code. Move the sync commit forward with `--write-sync` only after you have confirmed that the model still describes the code. `DESIGN.md` is not hashed, so read its "Queue mechanics" section yourself.

## How to run

```sh
formal/queue/check.sh              # hashes, two passing configs, four break configs
formal/queue/check.sh --check-sync
formal/queue/check.sh --write-sync
```

The script needs `java` on `PATH`. Without it, it runs `mise exec java@21 -- java`. It downloads `tla2tools.jar` v1.7.4 into `${XDG_CACHE_HOME:-$HOME/.cache}/hogtop-formal/`, checks its sha256, and keeps every TLC log there, outside the repository.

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
| `breaks/no-cost-check.cfg` | `Invariant BudgetFloorHolds is violated.` |
| `breaks/skip-smallest.cfg` | `Invariant BudgetFloorHolds is violated.` |
| `breaks/counter-ticket.cfg` | `Invariant TicketOrder is violated.` |
| `breaks/no-poll-fairness.cfg` | `Temporal properties were violated.` |

TLC exits 0 when a run passes. It exits 12 for a violated invariant, and 13 for a violated temporal property. `check.sh` reads the message, not only the exit code.

## What the model leaves out

Signals and their forwarding, worker variables, exit codes, the record's JSON format, the temporary file's lock, sync and rename, the poll pauses, pool names, how `HOGTOP_HELD` is checked, the folder checks, and `hold` liveness. A change to one of those has no model to update.

## Code and DESIGN.md differ

DESIGN.md says only the head of the line is admitted. `admit()` in `src/queue/admission.rs` admits the longest prefix of the line that fits. `Queue::pass` then acts only on the caller's own ticket, so a waiter behind a fitting head can become a holder first. The model follows the code, and `TicketOrder` still covers the ticket counter.
