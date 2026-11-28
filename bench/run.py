#!/usr/bin/env python3
"""Replay three agent sessions that start test suites at the same moment.

A round runs the sessions twice: once without hogtop, and once with every suite
behind `hogtop --`. Each run samples the machine every 200 ms until all sessions
exit. Rounds alternate the two modes, and the summary prints the median and the
spread of each metric. Raw samples go to bench/results/.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

SAMPLE_INTERVAL_S = 0.2
POLL_INTERVAL_S = 0.02
SESSIONS = 3
MODES = ("plain", "hogtop")
RESULTS_DIR = Path(__file__).resolve().parent / "results"
REPO_ROOT = Path(__file__).resolve().parent.parent

SMOKE = {"rounds": 1, "work": 4000, "memory_mb": 32}
DEFAULTS = {"rounds": 4, "work": 24000, "memory_mb": 128}
SESSION_COST = 1
MAX_WAIT_S = 600


class Machine:
    def __init__(self) -> None:
        self.cores = _cores()
        self.memory_total_mib = _memory_total_mib()
        self.platform = platform.platform()

    def as_dict(self) -> dict:
        return {
            "platform": self.platform,
            "cores": self.cores,
            "memory_total_mib": round(self.memory_total_mib, 1),
        }


def _cores() -> int:
    try:
        return len(os.sched_getaffinity(0))
    except AttributeError:
        return os.cpu_count() or 1


_TOTAL_MIB: float | None = None


def _memory_total_mib() -> float:
    global _TOTAL_MIB
    if _TOTAL_MIB is None:
        if sys.platform == "darwin":
            _TOTAL_MIB = int(_sysctl("hw.memsize")) / (1024 * 1024)
        else:
            with open("/proc/meminfo", encoding="ascii") as meminfo:
                fields = _meminfo(meminfo)
            _TOTAL_MIB = fields["MemTotal"] / 1024
    return _TOTAL_MIB


def _sysctl(name: str) -> str:
    return subprocess.run(
        ["sysctl", "-n", name], capture_output=True, text=True, check=True
    ).stdout.strip()


def _meminfo(lines) -> dict[str, int]:
    fields = {}
    for line in lines:
        key, _, value = line.partition(":")
        if value:
            fields[key.strip()] = int(value.split()[0])
    return fields


def _size_mib(text: str) -> float:
    match = re.match(r"([\d.]+)\s*([KMGT])", text.strip())
    if not match:
        raise ValueError(f"cannot read a size from {text!r}")
    value = float(match.group(1))
    return value * {"K": 1 / 1024, "M": 1, "G": 1024, "T": 1024 * 1024}[match.group(2)]


def sample_machine() -> dict:
    load1 = os.getloadavg()[0]
    if sys.platform == "darwin":
        return _sample_darwin(load1)
    return _sample_linux(load1)


def _sample_darwin(load1: float) -> dict:
    stats = subprocess.run(
        ["vm_stat"], capture_output=True, text=True, check=True
    ).stdout
    page_size = 4096
    for line in stats.splitlines():
        match = re.search(r"page size of (\d+) bytes", line)
        if match:
            page_size = int(match.group(1))
            break
    pages = {}
    for line in stats.splitlines():
        key, _, value = line.partition(":")
        digits = value.strip().rstrip(".")
        if digits.isdigit():
            pages[key.strip()] = int(digits)
    free_pages = (
        pages.get("Pages free", 0)
        + pages.get("Pages inactive", 0)
        + pages.get("Pages speculative", 0)
    )
    used_mib = _memory_total_mib() - free_pages * page_size / (1024 * 1024)
    swap = _sysctl("vm.swapusage")
    used_swap = re.search(r"used\s*=\s*([\d.]+\s*[KMGT])", swap)
    return {
        "load1": load1,
        "memory_mib": used_mib,
        "swap_mib": _size_mib(used_swap.group(1)) if used_swap else 0.0,
    }


def _sample_linux(load1: float) -> dict:
    with open("/proc/meminfo", encoding="ascii") as meminfo:
        fields = _meminfo(meminfo)
    used_mib = (fields["MemTotal"] - fields["MemAvailable"]) / 1024
    used_swap_mib = (fields["SwapTotal"] - fields["SwapFree"]) / 1024
    return {"load1": load1, "memory_mib": used_mib, "swap_mib": used_swap_mib}


def cargo(*args: str) -> list[str]:
    if shutil.which("mise"):
        return ["mise", "exec", "--", "cargo", *args]
    return ["cargo", *args]


def build(repo_root: Path) -> tuple[Path, Path]:
    commands = [
        cargo("build", "--release", "--locked"),
        cargo(
            "build",
            "--release",
            "--manifest-path",
            "bench/suite/Cargo.toml",
        ),
    ]
    for command in commands:
        print("+ " + " ".join(command), flush=True)
        subprocess.run(command, cwd=repo_root, check=True)
    hogtop = repo_root / "target" / "release" / "hogtop"
    suite = repo_root / "bench" / "suite" / "target" / "release" / "bench-suite"
    for binary in (hogtop, suite):
        if not binary.exists():
            raise SystemExit(f"missing binary after build: {binary}")
    return hogtop, suite


def clean_env() -> dict[str, str]:
    dropped = {name for name in os.environ if name.startswith("HOGTOP_")}
    dropped |= {"VITEST_MAX_WORKERS", "CARGO_BUILD_JOBS", "GOMAXPROCS"}
    return {name: value for name, value in os.environ.items() if name not in dropped}


def warn_if_busy(load1: float, machine: Machine) -> None:
    if load1 > machine.cores / 2:
        print(
            f"warning: 1-minute load is {load1:.1f} on {machine.cores} cores; "
            "this run measures other work too",
            file=sys.stderr,
        )


def run_mode(
    mode: str,
    config: dict,
    hogtop: Path,
    suite: Path,
    home: Path,
    machine: Machine,
) -> dict:
    env = clean_env()
    suite_command = [
        str(suite),
        "--work",
        str(config["work"]),
        "--memory-mb",
        str(config["memory_mb"]),
    ]
    if mode == "hogtop":
        env["HOGTOP_HOME"] = str(home)
        command = [
            str(hogtop),
            "--cost",
            str(SESSION_COST),
            "--max-wait",
            str(MAX_WAIT_S),
            "--",
            *suite_command,
        ]
    else:
        command = suite_command

    before = sample_machine()
    warn_if_busy(before["load1"], machine)

    start = time.monotonic()
    procs = [
        subprocess.Popen(
            command,
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        )
        for _ in range(SESSIONS)
    ]
    ends: list[float | None] = [None] * SESSIONS
    codes: list[int | None] = [None] * SESSIONS
    samples = []
    peak = {
        "load1": before["load1"],
        "memory_mib": before["memory_mib"],
        "swap_mib": before["swap_mib"],
    }
    next_sample = start
    try:
        while any(end is None for end in ends):
            now = time.monotonic()
            if now >= next_sample:
                sample = sample_machine()
                samples.append(
                    [
                        round(now - start, 3),
                        round(sample["load1"], 3),
                        round(sample["memory_mib"], 1),
                        round(sample["swap_mib"], 1),
                    ]
                )
                for key in peak:
                    peak[key] = max(peak[key], sample[key])
                next_sample = now + SAMPLE_INTERVAL_S
            for index, proc in enumerate(procs):
                if ends[index] is None:
                    code = proc.poll()
                    if code is not None:
                        ends[index] = time.monotonic()
                        codes[index] = code
            time.sleep(POLL_INTERVAL_S)
    finally:
        stop(procs)

    output = []
    for proc in procs:
        try:
            text = proc.stderr.read() if proc.stderr else ""
        finally:
            if proc.stderr:
                proc.stderr.close()
        output.append(text.strip())

    finished = [end for end in ends if end is not None]
    total = max(finished) - start if finished else 0.0
    return {
        "mode": mode,
        "started_at": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "load_before": round(before["load1"], 3),
        "sessions": [
            {
                "wall_s": round(end - start, 3),
                "exit_code": code,
                "output": text,
            }
            for end, code, text in zip(ends, codes, output)
        ],
        "wall_s": round(total, 3),
        "peak_load1": round(peak["load1"], 3),
        "peak_memory_mib": round(peak["memory_mib"], 1),
        "peak_swap_mib": round(peak["swap_mib"], 1),
        "samples": samples,
    }


def stop(procs: list[subprocess.Popen]) -> None:
    for proc in procs:
        if proc.poll() is None:
            proc.terminate()
    for proc in procs:
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


def run_round(
    index: int,
    config: dict,
    hogtop: Path,
    suite: Path,
    home: Path,
    machine: Machine,
) -> list[dict]:
    order = MODES if index % 2 == 0 else tuple(reversed(MODES))
    runs = []
    for mode in order:
        print(f"round {index + 1}, {mode} mode", file=sys.stderr, flush=True)
        run = run_mode(mode, config, hogtop, suite, home, machine)
        failed = [s for s in run["sessions"] if s["exit_code"] != 0]
        if failed:
            raise RuntimeError(
                f"{mode} mode failed with exit codes {[s['exit_code'] for s in failed]}"
            )
        runs.append(run)
    return runs


def metric_values(runs: list[dict], mode: str, pick) -> list[float]:
    return [
        pick(run)
        for run in runs
        if run["mode"] == mode
    ]


def session_walls(runs: list[dict], mode: str) -> list[float]:
    walls = []
    for run in runs:
        if run["mode"] == mode:
            walls.extend(session["wall_s"] for session in run["sessions"])
    return walls


def workers_per_suite(runs: list[dict], mode: str) -> list[float]:
    counts = []
    for run in runs:
        if run["mode"] != mode:
            continue
        for session in run["sessions"]:
            match = re.search(r"workers=(\d+)", session["output"])
            if match:
                counts.append(float(match.group(1)))
    return counts


def format_cell(values: list[float], digits: int) -> str:
    if not values:
        return "-"
    median = statistics.median(values)
    return f"{median:.{digits}f} [{min(values):.{digits}f}, {max(values):.{digits}f}]"


def summary(runs: list[dict]) -> dict:
    metrics = {
        "total_wall_s": lambda run: run["wall_s"],
        "peak_load1": lambda run: run["peak_load1"],
        "peak_memory_mib": lambda run: run["peak_memory_mib"],
        "peak_swap_mib": lambda run: run["peak_swap_mib"],
    }
    result = {}
    for name, pick in metrics.items():
        result[name] = {mode: metric_values(runs, mode, pick) for mode in MODES}
    for mode in MODES:
        result.setdefault("session_wall_s", {})[mode] = session_walls(runs, mode)
        result.setdefault("workers_per_suite", {})[mode] = workers_per_suite(runs, mode)
    return result


def print_table(summary_data: dict, machine: Machine, load_before: float) -> None:
    rows = [
        (
            "Session wall time, s",
            "session_wall_s",
            2,
        ),
        ("Total wall time, s", "total_wall_s", 2),
        ("Workers per suite", "workers_per_suite", 0),
        ("Peak 1-minute load", "peak_load1", 2),
        ("Peak memory, MiB", "peak_memory_mib", 0),
        ("Peak swap, MiB", "peak_swap_mib", 0),
    ]
    print()
    print(
        f"{machine.cores} cores, {machine.memory_total_mib / 1024:.1f} GiB, "
        f"{machine.platform}"
    )
    print(f"1-minute load before the run: {load_before:.2f}")
    print()
    print("| Metric | Without hogtop | With hogtop |")
    print("| --- | --- | --- |")
    for label, key, digits in rows:
        cells = [format_cell(summary_data[key][mode], digits) for mode in MODES]
        print(f"| {label} | {cells[0]} | {cells[1]} |")
    print()
    print("Each cell is the median with the minimum and maximum across rounds in brackets.")


def write_results(payload: dict) -> Path:
    RESULTS_DIR.mkdir(parents=True, exist_ok=True)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    path = RESULTS_DIR / f"bench-{stamp}.json"
    path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    return path


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--smoke", action="store_true", help="tiny suites, one round, under a minute"
    )
    parser.add_argument("--rounds", type=int, help="number of A B / B A rounds")
    parser.add_argument("--work", type=int, help="total CPU work units per suite")
    parser.add_argument("--memory-mb", type=int, help="MiB each suite worker allocates")
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    base = SMOKE if args.smoke else DEFAULTS
    config = {
        "rounds": args.rounds if args.rounds is not None else base["rounds"],
        "work": args.work if args.work is not None else base["work"],
        "memory_mb": args.memory_mb if args.memory_mb is not None else base["memory_mb"],
        "sessions": SESSIONS,
        "session_cost": SESSION_COST,
        "max_wait_s": MAX_WAIT_S,
        "sample_interval_ms": int(SAMPLE_INTERVAL_S * 1000),
        "smoke": args.smoke,
    }
    if config["rounds"] < 1 or config["work"] < 1 or config["memory_mb"] < 0:
        raise SystemExit("rounds and work must be positive, memory_mb must not be negative")

    machine = Machine()
    load_before = os.getloadavg()[0]
    warn_if_busy(load_before, machine)

    hogtop, suite = build(REPO_ROOT)
    home = Path(tempfile.mkdtemp(prefix="hogtop-bench-"))
    runs = []
    error = None
    try:
        for index in range(config["rounds"]):
            runs.extend(run_round(index, config, hogtop, suite, home, machine))
    except (RuntimeError, KeyboardInterrupt) as exc:
        error = str(exc) or type(exc).__name__
        print(f"error: {error}", file=sys.stderr)
    finally:
        shutil.rmtree(home, ignore_errors=True)

    summary_data = summary(runs)
    payload = {
        "machine": machine.as_dict(),
        "load_before": round(load_before, 3),
        "config": config,
        "runs": runs,
        "summary": summary_data,
    }
    if error:
        payload["error"] = error
    path = write_results(payload)
    print_table(summary_data, machine, load_before)
    print(f"Raw samples: {path}")
    if error:
        return 1
    if any(run["peak_load1"] > machine.cores / 2 for run in runs):
        print("warning: load passed half the cores during the run; the result measured other work too")
    return 0


if __name__ == "__main__":
    sys.exit(main())
