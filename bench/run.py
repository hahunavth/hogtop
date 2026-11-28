#!/usr/bin/env python3
"""Replay three agent sessions that start test suites at the same moment.

A round runs the sessions twice, once without hogtop and once with every suite
behind `hogtop --`, and alternates the two modes, waiting for a quiet machine
between runs. A run reports its session walls in finish order, peak suite
workers, and the rise in memory and swap. Samples go to bench/results/.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import re
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from datetime import datetime, timezone
from itertools import accumulate
from pathlib import Path

SAMPLE_INTERVAL_S, WAIT_INTERVAL_S, WAIT_LIMIT_S = 0.2, 2.0, 120.0
SESSION_COST, MAX_WAIT_S, SESSIONS = 1, 600, 3
MODES = ("plain", "hogtop")
RESULTS_DIR = Path(__file__).resolve().parent / "results"
REPO_ROOT = Path(__file__).resolve().parent.parent
SMOKE = {"rounds": 1, "work": 4000, "memory_fraction": 0.1}
DEFAULTS = {"rounds": 4, "work": 24000, "memory_fraction": 1.25}
SCALES = {"K": 1 / 1024, "M": 1, "G": 1024}
WORKER_LINE = re.compile(r"worker=\d+ start=([\d.]+) end=([\d.]+)")
WORKERS_LINE = re.compile(r"workers=(\d+)")
SWAP_UNIT = re.compile(r"used\s*=\s*([\d.]+)\s*([KMG])")

def _run(*command: str) -> str:
    return subprocess.run(command, capture_output=True, text=True, check=True).stdout

def _meminfo() -> dict[str, int]:
    with open("/proc/meminfo", encoding="ascii") as meminfo:
        fields = (line.partition(":") for line in meminfo)
        return {key.strip(): int(value.split()[0]) for key, _, value in fields if value}

def sample_machine(total_mib: float) -> tuple[float, float]:
    if sys.platform == "darwin":
        return _usage_darwin(total_mib)
    fields = _meminfo()
    return ((fields["MemTotal"] - fields["MemAvailable"]) / 1024,
            (fields["SwapTotal"] - fields["SwapFree"]) / 1024)

def _usage_darwin(total_mib: float) -> tuple[float, float]:
    stats = _run("vm_stat")
    pages = {key.strip(): int(value.strip().rstrip(".")) for key, _, value
             in (line.partition(":") for line in stats.splitlines())
             if value.strip().rstrip(".").isdigit()}
    free = sum(pages.get(page, 0) for page in
               ("Pages free", "Pages inactive", "Pages speculative"))
    size = re.search(r"page size of (\d+) bytes", stats)
    used = SWAP_UNIT.search(_run("sysctl", "-n", "vm.swapusage"))
    return (total_mib - free * (int(size.group(1)) if size else 4096) / 2**20,
            float(used.group(1)) * SCALES[used.group(2)] if used else 0.0)

def build() -> tuple[Path, Path]:
    cargo = ["mise", "exec", "--", "cargo"] if shutil.which("mise") else ["cargo"]
    for extra in ([], ["--manifest-path", "bench/suite/Cargo.toml"]):
        command = cargo + ["build", "--release", "--locked", *extra]
        print("+ " + " ".join(command), file=sys.stderr, flush=True)
        subprocess.run(command, cwd=REPO_ROOT, check=True)
    return (REPO_ROOT / "target/release/hogtop",
            REPO_ROOT / "bench/suite/target/release/bench-suite")

def clean_env() -> dict[str, str]:
    dropped = {"VITEST_MAX_WORKERS", "CARGO_BUILD_JOBS", "GOMAXPROCS"}
    return {name: value for name, value in os.environ.items()
            if name not in dropped and not name.startswith("HOGTOP_")}

def stop(procs: list[subprocess.Popen]) -> None:
    for proc in procs:
        proc.terminate()
    for proc in procs:
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()

def max_concurrent_workers(texts: list[str]) -> int:
    events = sorted((float(at), delta) for text in texts
                    for start, end in WORKER_LINE.findall(text)
                    for at, delta in ((start, 1), (end, -1)))
    return max(accumulate(delta for _, delta in events), default=0)

def run_mode(mode: str, config: dict, suite: Path, hogtop: Path, home: Path,
             machine: dict) -> dict:
    env = clean_env()
    command = [str(suite), "--work", str(config["work"]),
               "--memory-mb", str(config["memory_mb"])]
    if mode == "hogtop":
        env["HOGTOP_HOME"] = str(home)
        command = [str(hogtop), "--cost", str(SESSION_COST),
                   "--max-wait", str(MAX_WAIT_S), "--", *command]
    load_before = os.getloadavg()[0]
    start_memory, start_swap = sample_machine(machine["memory_total_mib"])
    start = time.monotonic()
    procs = [subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL,
                              stderr=subprocess.PIPE, text=True)
             for _ in range(SESSIONS)]
    exits: list[tuple[float, int] | None] = [None] * SESSIONS

    def wait(index: int, proc: subprocess.Popen) -> None:
        code = proc.wait()
        exits[index] = (time.monotonic() - start, code)

    threads = [threading.Thread(target=wait, args=(index, proc), daemon=True)
               for index, proc in enumerate(procs)]
    for thread in threads: thread.start()
    samples = []
    try:
        while any(thread.is_alive() for thread in threads):
            memory, swap = sample_machine(machine["memory_total_mib"])
            samples.append([round(time.monotonic() - start, 3),
                            round(max(memory - start_memory, 0.0), 1),
                            round(max(swap - start_swap, 0.0), 1)])
            time.sleep(SAMPLE_INTERVAL_S)
    finally:
        stop(procs)
    for thread in threads: thread.join()
    outputs = [proc.stderr.read() for proc in procs]
    for proc in procs: proc.stderr.close()
    sessions = sorted(({"wall_s": round(wall, 3), "exit_code": code, "output": text}
                       for (wall, code), text in zip(exits, outputs)),
                      key=lambda session: session["wall_s"])
    counts = [int(m.group(1)) for m in map(WORKERS_LINE.search, outputs) if m]
    return {
        "mode": mode, "sessions": sessions, "load_before": round(load_before, 3),
        "workers_per_suite": statistics.median(counts) if counts else 0,
        "peak_workers": max_concurrent_workers(outputs),
        "memory_rise_mib": max((sample[1] for sample in samples), default=0.0),
        "swap_rise_mib": max((sample[2] for sample in samples), default=0.0),
        "failed": any(session["exit_code"] != 0 for session in sessions),
        "samples": samples,
    }

def wait_for_quiet(target: float) -> bool:
    deadline = time.monotonic() + WAIT_LIMIT_S
    while os.getloadavg()[0] > target and time.monotonic() < deadline:
        time.sleep(WAIT_INTERVAL_S)
    return os.getloadavg()[0] <= target

ROWS = [
    ("First session wall time, s", 2, lambda run: run["sessions"][0]["wall_s"]),
    ("Second session wall time, s", 2, lambda run: run["sessions"][1]["wall_s"]),
    ("Last session wall time, s", 2, lambda run: run["sessions"][2]["wall_s"]),
    ("Workers per suite", 0, lambda run: run["workers_per_suite"]),
    ("Peak suite workers", 0, lambda run: run["peak_workers"]),
    ("Peak memory rise, MiB", 0, lambda run: run["memory_rise_mib"]),
    ("Peak swap rise, MiB", 0, lambda run: run["swap_rise_mib"]),
]

def cell(runs: list[dict], pick, digits: int) -> str:
    values = [pick(run) for run in runs]
    if not values: return "-"
    return (f"{statistics.median(values):.{digits}f} "
            f"[{min(values):.{digits}f}, {max(values):.{digits}f}]")

def print_report(runs: list[dict], machine: dict, config: dict) -> None:
    loads = ", ".join(f"{run['load_before']:.2f}" for run in runs)
    print(f"\n{machine['cores']} cores, {machine['memory_total_mib'] / 1024:.1f} GiB, "
          f"{machine['platform']}")
    print(f"Memory per worker: {config['memory_mb']} MiB. Plain mode allocates "
          f"{config['memory_mb'] * SESSIONS * machine['plain_workers'] / 1024:.1f} GiB "
          f"across {SESSIONS} suites of {machine['plain_workers']} workers.")
    print(f"1-minute load before each run: {loads}\n")
    print("| Metric | Without hogtop | With hogtop |\n| --- | --- | --- |")
    for label, digits, pick in ROWS:
        cells = [cell([run for run in runs if run["mode"] == mode and not run["failed"]],
                      pick, digits) for mode in MODES]
        print(f"| {label} | {cells[0]} | {cells[1]} |")
    print("\nMedian across rounds, with the minimum and maximum in brackets.")

def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--smoke", action="store_true", help="one tiny round")
    parser.add_argument("--rounds", type=int, help="number of A B / B A rounds")
    parser.add_argument("--work", type=int, help="total CPU work units per suite")
    parser.add_argument("--memory-mb", type=int, help="MiB each suite worker allocates")
    parser.add_argument("--memory-fraction", type=float,
                        help="share of memory plain mode allocates; --memory-mb wins")
    return parser.parse_args()

def main() -> int:
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    args = parse_args()
    base = SMOKE if args.smoke else DEFAULTS
    rounds = base["rounds"] if args.rounds is None else args.rounds
    work = base["work"] if args.work is None else args.work
    if rounds < 1 or work < 1:
        raise SystemExit("rounds and work must be positive")
    if args.memory_mb is not None and args.memory_mb < 1:
        raise SystemExit("memory_mb must be positive")
    hogtop, suite = build()
    baseline = os.getloadavg()[0]
    total_mib = (int(_run("sysctl", "-n", "hw.memsize").strip()) / (1024 * 1024)
                 if sys.platform == "darwin" else _meminfo()["MemTotal"] / 1024)
    cores = int(_run(str(suite), "--cpus").strip())
    machine = {"platform": platform.platform(), "cores": cores,
               "memory_total_mib": round(total_mib, 1),
               "plain_workers": max(cores - 1, 1)}
    fraction = base["memory_fraction"] if args.memory_fraction is None else args.memory_fraction
    if fraction <= 0:
        raise SystemExit("memory_fraction must be positive")
    block = total_mib * fraction / (SESSIONS * machine["plain_workers"])
    memory_mb = args.memory_mb if args.memory_mb is not None else round(block)
    config = {"rounds": rounds, "work": work, "memory_mb": max(1, memory_mb),
              "memory_fraction": None if args.memory_mb is not None else fraction,
              "sessions": SESSIONS, "smoke": args.smoke}
    target = baseline + max(1.0, cores / 4)
    warned = False

    def warn_busy(when: str) -> None:
        nonlocal warned
        if not warned:
            warned = True
            print(f"warning: 1-minute load is {os.getloadavg()[0]:.1f} on "
                  f"{cores} cores {when}; the result measures other work too",
                  file=sys.stderr, flush=True)

    if baseline > cores / 2:
        warn_busy("at the start")
    home = Path(tempfile.mkdtemp(prefix="hogtop-bench-"))
    runs: list[dict] = []
    try:
        for index in range(rounds):
            for position, mode in enumerate(MODES if index % 2 == 0 else MODES[::-1]):
                if (index or position) and not wait_for_quiet(target): warn_busy("after the wait")
                print(f"round {index + 1}, {mode} mode", file=sys.stderr, flush=True)
                run = run_mode(mode, config, suite, hogtop, home, machine)
                runs.append(run)
                if run["failed"]:
                    codes = [s["exit_code"] for s in run["sessions"]]
                    print(f"error: {mode} in round {index + 1}: {codes}",
                          file=sys.stderr, flush=True)
    finally:
        shutil.rmtree(home, ignore_errors=True)

    RESULTS_DIR.mkdir(parents=True, exist_ok=True)
    path = RESULTS_DIR / f"bench-{datetime.now(timezone.utc):%Y%m%dT%H%M%SZ}.json"
    payload = {"machine": machine, "config": config, "runs": runs}
    path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    print_report(runs, machine, config)
    print(f"Raw samples: {path}")
    return 1 if any(run["failed"] for run in runs) else 0

if __name__ == "__main__":
    sys.exit(main())
