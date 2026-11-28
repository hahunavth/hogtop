# bench

This folder replays the problem in DESIGN.md. Three agent sessions start a test suite at the same moment. The bench runs that once without hogtop and once with every suite behind `hogtop --`, then compares what each mode cost the machine.

## What it measures

- **Session wall time.** How long each suite ran, from the start of the run to that session's exit. With hogtop, the wait in the queue counts too.
- **Total wall time.** From the start of the first session until the last session exits.
- **Workers per suite.** The worker count each suite used. A suite takes `HOGTOP_CPUS` when hogtop sets it, and cores minus one otherwise.
- **Peak 1-minute load, peak memory, peak swap.** The highest value the bench sampled every 200 ms. Memory and swap are system-wide, and they include what the machine used before the run.
- **The machine.** Cores, total memory, and the operating system. The bench also records the 1-minute load before the run.

The suite is synthetic. `bench/suite` is a small Rust crate: each worker does a share of a fixed amount of CPU work and allocates a block of memory that it touches. The total work in a suite is fixed, so fewer workers means each worker does more. This stands in for Vitest and other runners, which start one worker per core minus one and hold a heap in each worker.

Both modes run on the same machine in the same round. Rounds alternate the order (A B, then B A), so a drift on the machine does not favour one mode. Each cell in the table is the median across rounds, and the brackets show the minimum and maximum.

## Run it

```sh
python3 bench/run.py
```

The runner does five things:

1. It builds hogtop and the suite in release mode, through `mise` when that is installed.
2. It creates a temporary `HOGTOP_HOME`, so the bench queue never meets the queue on your machine.
3. It runs four rounds of two runs. A run starts three sessions at once: without hogtop, or behind `hogtop --cost 1 --max-wait 600 --`.
4. It prints a Markdown table.
5. It writes the raw samples to `bench/results/bench-<UTC time>.json`. Git ignores that folder.

Each session gets a clean environment. The runner drops `HOGTOP_*` and the worker variables, so a queue that wraps the bench cannot make the inner calls skip the line. Both modes start from the same worker count.

The bench queue uses its default budget of a quarter of the cores. On a 10-core machine that is 2 points, so three sessions that take 1 point each run two at a time, and the third waits.

For a tiny run of one round, use `--smoke`:

```sh
python3 bench/run.py --smoke
```

The smoke run checks that the plumbing works. It measures nothing, because the suites are too short to move the 1-minute load and the machine may be busy.

`--rounds`, `--work`, and `--memory-mb` override the defaults. `--work` is the total CPU work in a suite. `--memory-mb` is the block that each suite worker allocates.

## A quiet machine

A result means something only when the bench is the heaviest work on the machine.

- The 1-minute load must be below half the cores before the run. The bench prints a warning when it is not, and the result then measures other work as well as the bench.
- Stop other heavy work for the duration: builds, test runs, other agents, and Docker Compose stacks. A bench that runs beside them is a smoke test.
- Run one bench at a time. Two benches queue against each other and measure the queue.
- On a laptop, keep the power connected. Battery mode can lower the clock while a round runs.

The peak memory and peak swap values are system-wide. A machine that already swaps a lot shows swap in both modes, and the difference between the modes is the part that matters.
