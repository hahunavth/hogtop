# bench

This folder measures what three agent sessions that start test suites together cost a machine, with and without hogtop. It answers one question: when three suites start together, what does each mode do to time, memory, and swap?

## What a round runs

A round runs the sessions twice. One run is plain, and one puts every suite behind `hogtop --cost 1 --max-wait 600 --`. Rounds alternate the order (plain then hogtop, then hogtop then plain), so a drift on the machine does not favour one mode.

Plain mode starts each suite with no hogtop wrapper. The suite uses `HOGTOP_CPUS` when it is set, and the core count minus one otherwise, which is what Vitest 4 does by default.

With hogtop, each session takes one budget point. The default budget is a quarter of the cores, at least one point (`src/run.rs`). Each session's worker count is the core count times its share of the budget. The core count therefore decides whether the sessions wait:

- With 12 or more cores the budget is 3 points or more, so all three sessions run at once and none waits.
- With 8 to 11 cores the budget is 2 points, so two sessions run at once and the third waits.
- With fewer than 8 cores the budget is 1 point, so the sessions run one at a time, each with as many workers as the core count.

## What it measures

- **Session wall time.** The time from the start of the run until that session exits, in finish order: first, second, and last. With hogtop, the queue wait counts toward the session that waited.
- **Workers per suite.** The worker count each suite used, from the line the suite prints.
- **Peak suite workers.** The most suite workers that ran at once, from the start and end time that each worker reports. The bench counts only its own workers, so other work on the machine does not raise this number.
- **Peak suite memory.** The peak suite worker count times the block size. Every worker fills its block and reads it again, so every page is touched, and the suites hold exactly that much at their peak. The bench counts its own memory, so other work on the machine does not raise this number.
- **Peak swap rise.** System-wide swap at its highest sample minus the value just before the run began. Samples come every 200 ms. A machine that already uses swap does not inflate the result. This is the one machine-wide number.
- **The machine.** Cores, total and available memory, the block size, operating system, and the 1-minute load before each run.

## The suite

`bench/suite` is a small Rust crate. Each worker fills its block with random data and reads the whole block again during the work, so it touches every page. The total CPU work in a suite is fixed, so fewer workers means each worker does more. This stands in for Vitest and other runners, which hold a heap in each worker.

The runner sizes the block from available memory, measured before the release build. `--memory-fraction` sets the share of available memory that plain mode's three suites hold. The default of 0.8 keeps plain mode at about 80% of available memory, so a default run does not swap. Hogtop mode runs fewer workers at once, so it holds less. `--smoke` uses 0.1.

`--past-memory` sizes plain mode to 125% of available memory instead. Run it only on a machine you can afford to lose. On a Mac, expect heavy swap writes, a much longer run, and on a disk low on space the out-of-memory dialog. On Linux without swap, or with zram, random data does not compress, so the OOM killer ends plain mode. On Linux with systemd-oomd, as on Ubuntu and Fedora, it can end the whole user session, terminal included.

```sh
python3 bench/run.py --past-memory
```

## What the numbers show

For CPU-only work, plain mode finishes first, because nothing waits. The queue can make the run longer. It lowers the memory the suites hold and the swap rise, and it keeps each session's time predictable: a session either runs at once with a fixed worker count or waits for a slot. Whether it waits depends on the core count, as above. The table reports the numbers; it does not pick a winner.

## Run it

```sh
python3 bench/run.py
```

If `mise exec` reports that `.mise.toml` is not trusted, run `mise trust .mise.toml` once in the repository first.

The runner does six things:

1. It reads the 1-minute load baseline and the available memory.
2. It builds hogtop and the suite in release mode, through `mise` when that is installed.
3. It reads the core count from the suite's `--cpus`, the same source hogtop uses.
4. It creates a temporary `HOGTOP_HOME`, so the bench queue never meets the queue on your machine.
5. It runs four rounds of two runs. The runner waits between runs until the 1-minute load falls back to the baseline, for at most 120 s.
6. It prints a Markdown table and writes the raw samples to `bench/results/bench-<UTC time>.json`. Git ignores that folder.

Each session gets a clean environment. The runner drops `HOGTOP_*` and the worker variables, so a queue that wraps the bench cannot make the inner calls skip the line. Both modes run the same command in the same environment; the worker count differs because plain mode uses the core count minus one and hogtop sets `HOGTOP_CPUS`.

For a tiny run of one round, use `--smoke`:

```sh
python3 bench/run.py --smoke
```

The smoke run checks that the plumbing works. It measures nothing, because the suites are too short and too small to press the machine.

`--rounds`, `--work`, `--memory-mb`, `--memory-fraction`, `--past-memory`, and `--timeout` override the defaults. `--work` is the total CPU work in a suite. `--memory-mb` is the block that each suite worker allocates, and it wins over `--memory-fraction`. `--memory-fraction` sizes that block from available memory. `--past-memory` sizes plain mode to 125% of available memory, and it cannot combine with `--memory-fraction`. `--timeout` is the longest that one run may take, in seconds, and it defaults to 900.

A run that reaches `--timeout` is stopped, and the runner reports it as timed out. A failed or timed-out run stays out of the table, and the bench exits with 1.

## A quiet machine

A result means something only when the bench is the heaviest work on the machine.

- Stop other heavy work for the duration: builds, test runs, other agents, and Docker Compose stacks. A bench that runs beside them is a smoke test.
- The bench waits between runs until the 1-minute load falls back to the baseline it read before the build, for at most 120 s. It prints one warning when the machine stays busy; the result then includes other work.
- Run one bench at a time. Two benches queue against each other and measure the queue.
- On a laptop, keep the power connected. Battery mode can lower the clock while a round runs.
