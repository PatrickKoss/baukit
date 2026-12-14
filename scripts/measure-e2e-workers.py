#!/usr/bin/env python3
"""Compares E2E_WORKERS counts on a product's browser steps.

Each round runs the steps once per count and the next round reverses the order, so a warm cache or
a busy minute does not favour one count. A run starts once the host's load is below --start-load.
The table feeds DEFAULT_WORKER_CAPS in templates/common/__strict__/scripts/gate.py. Build the
product's web app before the first run, and take a heavy-run slot: the counts load the whole host.
"""

import argparse
import os
import re
import statistics
import sys
import threading
import time
from dataclasses import dataclass
from pathlib import Path

from process_runner import run_process

DEFAULT_WORKERS = (4, 6, 8)
DEFAULT_STEPS = ("playwright", "webkit-repeats")
LOAD_SAMPLE_SECONDS = 1.0
START_POLL_SECONDS = 5.0
START_WAIT_SECONDS = 1800.0
FLAKY = re.compile(r"^\s*(\d+) flaky\b", re.M)


@dataclass(frozen=True)
class Run:
    workers: int
    seconds: float
    start_load: float
    peak_load: float
    flaky: int
    failed_step: str | None


class LoadPeak:
    def __init__(self, sample_seconds: float) -> None:
        self.peak = os.getloadavg()[0]
        self.sample_seconds = sample_seconds
        self.stopped = False
        self.thread = threading.Thread(target=self.watch, daemon=True)

    def watch(self) -> None:
        while not self.stopped:
            self.peak = max(self.peak, os.getloadavg()[0])
            time.sleep(self.sample_seconds)

    def __enter__(self) -> "LoadPeak":
        self.thread.start()
        return self

    def __exit__(self, *_: object) -> None:
        self.stopped = True
        self.thread.join()
        self.peak = max(self.peak, os.getloadavg()[0])


def order(workers: list[int], rounds: int) -> list[int]:
    runs: list[int] = []
    for index in range(rounds):
        runs.extend(workers if index % 2 == 0 else reversed(workers))
    return runs


def wait_for_load(limit: float) -> None:
    deadline = time.monotonic() + START_WAIT_SECONDS
    while (load := os.getloadavg()[0]) >= limit:
        if time.monotonic() >= deadline:
            raise SystemExit(f"measure-e2e-workers: the load stays at {load:.1f}, limit {limit}")
        time.sleep(START_POLL_SECONDS)


def measure(product: Path, steps: list[str], workers: int, log: Path) -> Run:
    environment = {**os.environ, "E2E_WORKERS": str(workers)}
    start_load = os.getloadavg()[0]
    failed_step = None
    started = time.monotonic()
    with LoadPeak(LOAD_SAMPLE_SECONDS) as load, log.open("wb") as output:
        for step in steps:
            result = run_process(
                ["sh", "scripts/quality-gate.sh", "--step", step],
                cwd=product,
                env=environment,
                stdout=output,
                stderr=output,
            )
            if result.returncode != 0:
                failed_step = step
                break
    seconds = time.monotonic() - started
    flaky = sum(map(int, FLAKY.findall(log.read_text(encoding="utf-8", errors="replace"))))
    return Run(workers, seconds, start_load, load.peak, flaky, failed_step)


def table(runs: list[Run]) -> list[str]:
    lines = [
        "| Workers | Passed | Median seconds | Range | Peak load | Flaky tests |",
        "| --- | --- | --- | --- | --- | --- |",
    ]
    for workers in sorted({run.workers for run in runs}):
        own = [run for run in runs if run.workers == workers]
        passed = [run.seconds for run in own if run.failed_step is None]
        median = f"{statistics.median(passed):.0f}" if passed else "none"
        spread = f"{min(passed):.0f} to {max(passed):.0f}" if passed else "none"
        lines.append(
            f"| {workers} | {len(passed)} of {len(own)} | {median} | {spread} "
            f"| {max(run.peak_load for run in own):.1f} | {sum(run.flaky for run in own)} |"
        )
    return lines


def positive(value: str) -> int:
    number = int(value)
    if number < 1:
        raise argparse.ArgumentTypeError(f"{value} is not a positive integer")
    return number


def parse(arguments: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("product", type=Path, help="checkout of a product with a web app")
    parser.add_argument("--workers", type=positive, nargs="+", default=list(DEFAULT_WORKERS))
    parser.add_argument("--steps", nargs="+", default=list(DEFAULT_STEPS))
    parser.add_argument("--rounds", type=positive, default=3)
    parser.add_argument("--start-load", type=float, default=8.0)
    parser.add_argument("--logs", type=Path, required=True, help="directory for one log per run")
    return parser.parse_args(arguments)


def main(arguments: list[str]) -> int:
    options = parse(arguments)
    options.logs.mkdir(parents=True, exist_ok=True)
    runs = []
    for index, workers in enumerate(order(options.workers, options.rounds), start=1):
        wait_for_load(options.start_load)
        log = options.logs / f"{index:02d}-workers-{workers}.log"
        run = measure(options.product, options.steps, workers, log)
        runs.append(run)
        outcome = f"failed in {run.failed_step}" if run.failed_step else "passed"
        print(
            f"run {index}: {workers} workers {outcome} after {run.seconds:.1f} s, load "
            f"{run.start_load:.1f} at the start and {run.peak_load:.1f} at the peak, log {log}",
            flush=True,
        )
    print("\n".join(table(runs)))
    return 1 if any(run.failed_step for run in runs) else 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
