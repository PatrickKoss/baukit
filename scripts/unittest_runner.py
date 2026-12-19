"""Runs each unittest module of a directory in its own process, several at a time."""

from __future__ import annotations

import argparse
import os
import re
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from fnmatch import fnmatch
from pathlib import Path

from process_runner import run_process
from step_count import environment_without_counts, note

DEFAULT_JOBS = 8
TEST_REPORT_VARIABLE = "BAUKIT_GATE_TEST_REPORT_DIR"
DURATIONS_FILE = "unittest-durations.txt"
RAN = re.compile(r"^Ran (\d+) tests? in ", re.MULTILINE)


@dataclass(frozen=True)
class ModuleResult:
    module: str
    returncode: int
    tests: int
    seconds: float
    output: str


def modules(start: Path, pattern: str, exclude: str | None) -> list[str]:
    paths = [
        path
        for path in start.glob(pattern)
        if path.is_file() and not (exclude and fnmatch(path.name, exclude))
    ]
    paths.sort(key=lambda path: path.stat().st_size, reverse=True)
    return [path.stem for path in paths]


def seed_tools(tools: Path, shared: Path | None) -> None:
    if shared is None or not shared.is_dir():
        return
    for subdir in ("bin", "markers", "lib"):
        source_dir = shared / subdir
        if not source_dir.is_dir():
            continue
        target_dir = tools / subdir
        target_dir.mkdir(parents=True, exist_ok=True)
        for entry in source_dir.iterdir():
            (target_dir / entry.name).symlink_to(entry.resolve())


def run_module(
    module: str, start: Path, tools_root: Path, shared_tools: Path | None = None
) -> ModuleResult:
    environment = environment_without_counts()
    environment["PYTHONPATH"] = os.pathsep.join(
        filter(None, [str(start), environment.get("PYTHONPATH")])
    )
    tools = tools_root / module
    tools.mkdir()
    seed_tools(tools, shared_tools)
    environment["BAUKIT_TOOLS_DIR"] = str(tools)
    began = time.monotonic()
    result = run_process(
        [sys.executable, "-m", "unittest", "--durations", "0", module],
        capture_output=True,
        text=True,
        env=environment,
    )
    output = result.stdout + result.stderr
    ran = RAN.search(output)
    return ModuleResult(
        module,
        result.returncode,
        int(ran.group(1)) if ran else 0,
        time.monotonic() - began,
        output,
    )


def run_all(
    names: list[str],
    start: Path,
    jobs: int,
    tools_root: Path,
    shared_tools: Path | None = None,
) -> list[ModuleResult]:
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        return list(pool.map(lambda name: run_module(name, start, tools_root, shared_tools), names))


def write_durations(results: list[ModuleResult]) -> None:
    directory = os.environ.get(TEST_REPORT_VARIABLE)
    if directory:
        output = "".join(result.output for result in results)
        (Path(directory) / DURATIONS_FILE).write_text(output)


def report(results: list[ModuleResult], seconds: float) -> int:
    for result in results:
        status = "ok" if result.returncode == 0 else "FAILED"
        print(
            f"{status} {result.module}: {result.tests} tests in {result.seconds:.1f}s",
            file=sys.stderr,
        )
    failed = [result for result in results if result.returncode != 0]
    for result in failed:
        print(f"\n===== FAILED {result.module} (exit {result.returncode}) =====", file=sys.stderr)
        print(result.output, file=sys.stderr)
    tests = sum(result.tests for result in results)
    note(f"checked {tests} tests")
    print(f"Ran {tests} tests in {len(results)} modules in {seconds:.1f}s", file=sys.stderr)
    if failed:
        names = ", ".join(result.module for result in failed)
        print(f"FAILED modules: {names}", file=sys.stderr)
        return 1
    print("OK", file=sys.stderr)
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--start", type=Path, required=True)
    parser.add_argument("--pattern", default="test_*.py")
    parser.add_argument("--exclude")
    parser.add_argument("--jobs", type=int, default=min(DEFAULT_JOBS, os.cpu_count() or 1))
    parser.add_argument("--tools-dir", type=Path, default=None)
    arguments = parser.parse_args(argv)
    names = modules(arguments.start, arguments.pattern, arguments.exclude)
    if not names:
        print(f"no modules match {arguments.pattern} in {arguments.start}", file=sys.stderr)
        return 1
    shared_tools = arguments.tools_dir.resolve() if arguments.tools_dir is not None else None
    began = time.monotonic()
    with tempfile.TemporaryDirectory() as tools_root:
        results = run_all(
            names,
            arguments.start.resolve(),
            max(1, arguments.jobs),
            Path(tools_root),
            shared_tools,
        )
    write_durations(results)
    return report(results, time.monotonic() - began)


if __name__ == "__main__":
    sys.exit(main())
