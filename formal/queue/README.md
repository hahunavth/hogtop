# The queue model

`queue.tla` is a TLA+ model of the queue in `src/queue/` and the wrapper in `src/run.rs`. TLC explores every interleaving of the actions below for the calls each config lists. It runs without Docker and without building the crate.

## What the check proves

- Every live holder fits the budget in force when the newest holder was admitted, the smallest budget among the live records and the caller (`BudgetFloorHolds`).
- A new ticket is above every ticket on disk at the join (`TicketOrder`).
- After a pass, no dead or damaged record is left, and no kept place has expired (`Swept`).
- A call whose cost is above every budget holds the budget alone (`OversizeAlone`).
- A waiter that stays a waiter is admitted (`Liveness`), when every call polls and every command exits.

## Run it

```sh
formal/queue/check.sh
```

The default run hashes the files in `sync.sha256`, then runs two passing configs and four break configs. It fails when a passing config fails, or when a break does not fail with its recorded message. The TLC output of each config stays in the cache folder, under `states/<config>/tlc.log`.

```sh
formal/queue/check.sh --check-sync   # compare the code with sync.sha256
formal/queue/check.sh --write-sync   # record the current hashes and commit
```

`check.sh` downloads `tla2tools.jar` v1.7.4 into `${XDG_CACHE_HOME:-$HOME/.cache}/hogtop-formal/` and verifies its sha256. The jar never enters the repository. The script uses `java` from `PATH`, and falls back to `mise exec java@21 -- java`.

## Bounds

- `queue.cfg` checks safety on three calls. Calls 1 and 2 cost one point each and can hold together. Call 3 has the smaller budget and a cost above every budget. Safety tickets are 0 to 3. A command has at most one child. Time runs 0 to 3, and a kept place lasts 2 time units.
- `queue-live.cfg` checks liveness on two calls, one person and one agent, with one time step and tickets 0 to 2. A fairness check over three calls takes much longer.
- The request key stands for the owner, folder and command that a kept place matches.

## The actions and the code

| Action | Code |
| --- | --- |
| `Join` | `Queue::join` in `src/queue/mod.rs` takes `state.lock`, reads the line, writes the record and runs one pass; `Snapshot::next_ticket` in `src/queue/home.rs` gives the ticket |
| `Poll` | `Queue::poll` in `src/queue/mod.rs` runs one pass |
| `GiveUp` | `Queue::give_up` in `src/queue/mod.rs` runs a last pass, then writes `kept_until` |
| `SpawnChild` | `run` in `src/run.rs` passes the record lock to the command with `fcntl_setfd` |
| `ChildExits`, `CommandDone` | `run` in `src/run.rs` waits for the command and drops the place |
| `Crash` | the kernel drops every lock of the call, and `read_record` in `src/queue/home.rs` finds the record unlocked |
| `Damage` | `Locked::read` in `src/queue/home.rs` removes a record it cannot read |
| `Nested` | `run` with `HOGTOP_HELD`, and `Home::holds` |
| `Tick` | the clock, `--max-wait` and `KEEP_PLACE_FOR` |
| `Stutter` | no code; the checker's stuttering step |
| every pass | `admit` in `src/queue/admission.rs` decides which records to drop and which to admit |

## The break configs

Each break removes one rule of the model. A break that passes means the property stopped guarding the rule.

- `breaks/no-cost-check.cfg` admits the head without checking that its cost fits. `BudgetFloorHolds` fails.
- `breaks/skip-smallest.cfg` admits against the caller's budget instead of the smallest live one. `BudgetFloorHolds` fails.
- `breaks/counter-ticket.cfg` takes the next ticket from a counter in each process instead of the highest ticket on disk. `TicketOrder` fails.
- `breaks/no-poll-fairness.cfg` takes the fairness of a waiter's polls away. `Liveness` fails.

## What the model leaves out

- Signals and their forwarding, worker variables, and the exit codes 125, 126 and 127.
- The record's JSON format. `Damage` stands for any record the reader cannot parse.
- The temporary file's lock, sync and rename. The model treats a write as one step, and a crash may leave a temporary file.
- The poll pauses of 20 ms to 250 ms.
- Pool names, since v0.1 has one pool.
- How `HOGTOP_HELD` is checked, by device and inode.
- The folder checks for a symbolic link, another owner and a network file system.
- `hold` liveness, which arrives in v0.2.

## Keeping it in step

`sync.sha256` records the commit and the sha256 of the files the model describes. Run `formal/queue/check.sh --check-sync` before you trust the model. Move the sync commit forward with `--write-sync` only after you confirm that the model still describes the code.

## Code and DESIGN.md differ

DESIGN.md says only the head of the line is admitted. `admit()` in `src/queue/admission.rs` admits the longest prefix of the line that fits, and its test "heads are admitted in order while they fit" expects three admits on a budget of three. `Queue::pass` then acts only on the caller's own ticket, so a waiter behind a fitting head can turn its record into a holder first. The model follows the code, so it admits a prefix and the caller converts its own record. Ticket order still holds. Start order can differ from ticket order.
