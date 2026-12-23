#!/usr/bin/env python3
"""Run `cargo kani` crates in parallel and validate every harness log."""

from __future__ import annotations

import argparse
import concurrent.futures
import contextlib
import fcntl
import os
import re
import signal
import subprocess
import sys
import threading
import time
from dataclasses import dataclass
from pathlib import Path

import proof_headers
from process_runner import end_now, run_process, running_process, stop_signals_held
from step_count import environment_without_counts, note

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_TIMEOUT_SECONDS = 1800
DEFAULT_WORKERS = 4
VERUS_CRATE = "verus"
VERUS_EQUIVALENCE = Path("verus/equivalence")
# Off-by-default features that compile a crate's Kani harness modules.
CRATE_FEATURES: dict[str, tuple[str, ...]] = {
    "baukit-core": ("media-grants",),
    "baukit-integrations": ("oauth-state",),
    "baukit-suite": ("platform",),
}

HARNESS = re.compile(r"^Checking harness (?P<path>\S+?)\.\.\.$", re.MULTILINE)
THREAD_HARNESS = re.compile(r"^Thread (?P<tid>\d+): Checking harness (?P<path>\S+?)\.\.\.$")
THREAD_PREFIX = re.compile(r"^Thread (?P<tid>\d+):(?:\s+(?P<rest>.*))?$")
SUMMARY_HEADER = "Manual Harness Summary:"
COVERS = re.compile(
    r"^ \*\* (?P<reached>\d+) of (?P<total>\d+) cover properties satisfied", re.MULTILINE
)
FAILED_CHECK = re.compile(r"^Failed Checks: (?P<description>.*)$", re.MULTILINE)
SUCCESS = re.compile(r"^VERIFICATION:- SUCCESSFUL", re.MULTILINE)
# The harness needs a higher unwind bound. That says nothing about the property.
UNWINDING = "unwinding assertion"


@dataclass(frozen=True)
class HarnessRun:
    name: str
    verified: bool
    failed_checks: tuple[str, ...]
    covers_reached: int
    covers: int

    @property
    def refuted(self) -> bool:
        return any(not check.startswith(UNWINDING) for check in self.failed_checks)

    @property
    def vacuity(self) -> str | None:
        """Why the harness may have checked nothing, or None."""
        if self.covers == 0:
            return "no `kani::cover!`"
        if self.covers_reached < self.covers:
            return f"only {self.covers_reached} of {self.covers} `kani::cover!` reached"
        return None


@dataclass(frozen=True)
class KaniTarget:
    crate: str
    directory: Path
    package: str | None
    features: tuple[str, ...]
    harnesses: tuple[str, ...]


@dataclass(frozen=True)
class TargetResult:
    target: KaniTarget
    returncode: int | None
    output: str
    elapsed: float
    errors: tuple[str, ...]

    @property
    def ok(self) -> bool:
        return self.returncode == 0 and not self.errors


def _build_run(path: str, output: str) -> HarnessRun:
    covers = COVERS.search(output)
    return HarnessRun(
        path.rsplit("::", 1)[-1],
        bool(SUCCESS.search(output)),
        tuple(found["description"] for found in FAILED_CHECK.finditer(output)),
        int(covers["reached"]) if covers else 0,
        int(covers["total"]) if covers else 0,
    )


def _parse_threaded(log: str) -> list[HarnessRun]:
    """Parse `cargo kani -j N --output-format=terse` logs with interleaved Thread prefixes."""
    active: dict[str, str] = {}
    buffers: dict[str, list[str]] = {}
    current_tid: str | None = None
    runs: list[HarnessRun] = []

    def emit(tid: str) -> None:
        path = active.pop(tid)
        body = "\n".join(buffers.pop(tid, ()))
        runs.append(_build_run(path, body))

    for line in log.splitlines():
        if line.startswith(SUMMARY_HEADER):
            break
        if found := THREAD_HARNESS.match(line):
            tid = found["tid"]
            if tid in active:
                emit(tid)
            active[tid] = found["path"]
            buffers[tid] = []
            current_tid = None
        elif found := THREAD_PREFIX.match(line):
            tid = found["tid"]
            if tid in active:
                current_tid = tid
                rest = found["rest"]
                if rest:
                    buffers[tid].append(rest)
            else:
                current_tid = None
        elif current_tid is not None:
            buffers[current_tid].append(line)

    for tid in list(active):
        emit(tid)
    return runs


def parse(log: str) -> list[HarnessRun]:
    if any(THREAD_HARNESS.match(line) for line in log.splitlines()):
        return _parse_threaded(log)
    _, *pieces = HARNESS.split(log)
    return [
        _build_run(path, output) for path, output in zip(pieces[::2], pieces[1::2], strict=True)
    ]


def log_errors(expected: list[str] | tuple[str, ...], log: str) -> list[str]:
    """Harnesses of `expected` that the run did not verify, or verified vacuously."""
    runs = {run.name: run for run in parse(log)}
    errors = []
    for name in expected:
        run = runs.get(name)
        if run is None:
            errors.append(f"{name}: Kani did not run it, is its feature in kani_features?")
        elif not run.verified:
            errors.append(f"{name}: not verified")
        elif run.vacuity:
            errors.append(f"{name}: {run.vacuity}")
    return errors


def worker_split(total_workers: int, crate_count: int) -> tuple[int, int]:
    """Split workers into `(crate_workers, harness_jobs)` with product <= `total_workers`."""
    if total_workers < 1:
        raise ValueError(f"workers must be >= 1, got {total_workers}")
    if crate_count <= 1 or total_workers == 1:
        return 1, total_workers
    min_split_budget = 4
    if total_workers < min_split_budget:
        return min(crate_count, total_workers), 1
    max_crate_workers = 4
    crate_workers = min(crate_count, max(2, min(max_crate_workers, total_workers // 2)))
    harness_jobs = max(1, total_workers // crate_workers)
    return crate_workers, harness_jobs


def kani_command(target: KaniTarget, harness_jobs: int) -> list[str]:
    command = ["cargo", "kani"]
    if target.package is not None:
        command += ["-p", target.package]
    if target.features:
        command += ["--features", ",".join(target.features)]
    if harness_jobs > 1:
        command += ["-j", str(harness_jobs), "--output-format=terse"]
    return command


def kani_setup(env: dict[str, str]) -> None:
    """Serialize Kani's first-time setup across concurrent lanes and workers."""
    cache_home = Path(env.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    lock_path = cache_home / "baukit" / "kani-setup.lock"
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    with lock_path.open("w", encoding="utf-8") as lock_file:
        fcntl.flock(lock_file, fcntl.LOCK_EX)
        run_process(["cargo", "kani", "--version"], check=True, env=env)


def discover_targets(
    rust_root: Path,
    *,
    crates: list[str] | None = None,
    packages: list[str] | None = None,
    verus_equivalence: bool = False,
) -> list[KaniTarget]:
    proofs, _ = proof_headers.collect(rust_root)
    by_crate: dict[str, list[str]] = {}
    for proof in proofs:
        if proof.is_kani:
            by_crate.setdefault(proof.crate, []).append(proof.name)

    if verus_equivalence:
        harnesses = tuple(by_crate.get(VERUS_CRATE, ()))
        if not harnesses:
            return []
        return [KaniTarget(VERUS_CRATE, rust_root / VERUS_EQUIVALENCE, None, (), harnesses)]

    workspace_crates = sorted(crate for crate in by_crate if crate != VERUS_CRATE)
    if crates:
        unknown = [crate for crate in crates if crate not in by_crate or crate == VERUS_CRATE]
        if unknown:
            raise SystemExit(f"proof_kani: unknown Kani crate(s): {', '.join(unknown)}")
        selected = crates
    elif packages is not None:
        allowed = set(packages)
        selected = [crate for crate in workspace_crates if crate in allowed]
    else:
        selected = workspace_crates

    return [
        KaniTarget(
            crate,
            rust_root,
            crate,
            CRATE_FEATURES.get(crate, ()),
            tuple(by_crate[crate]),
        )
        for crate in selected
    ]


class ProcessRegistry:
    """Tracks live `cargo kani` process groups so timeouts and signals kill CBMC cleanly.

    The handler of a stop signal calls `kill_all`, so no such handler may run while the main thread
    has the lock.
    """

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._processes: set[subprocess.Popen] = set()
        self._cancelled = False

    def register(self, process: subprocess.Popen) -> bool:
        with stop_signals_held(), self._lock:
            if self._cancelled:
                return False
            self._processes.add(process)
            return True

    def unregister(self, process: subprocess.Popen) -> None:
        with stop_signals_held(), self._lock:
            self._processes.discard(process)

    def kill_all(self) -> None:
        with self._lock:
            self._cancelled = True
            running = list(self._processes)
        for process in running:
            _kill_group(process)


def _kill_group(process: subprocess.Popen) -> None:
    if process.poll() is not None:
        return
    with contextlib.suppress(ProcessLookupError):
        os.killpg(process.pid, signal.SIGKILL)


def run_target(
    target: KaniTarget,
    harness_jobs: int,
    timeout: int,
    env: dict[str, str],
    registry: ProcessRegistry,
) -> TargetResult:
    started = time.monotonic()
    command = kani_command(target, harness_jobs)
    with running_process(
        command,
        cwd=target.directory,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        errors="replace",
        start_new_session=True,
    ) as process:
        if not registry.register(process):
            end_now(process)
            return TargetResult(target, None, "", time.monotonic() - started, ("cancelled",))
        try:
            output, _ = process.communicate(timeout=timeout)
        except subprocess.TimeoutExpired as exc:
            end_now(process)
            partial = exc.output if isinstance(exc.output, str) else ""
            elapsed = time.monotonic() - started
            return TargetResult(
                target,
                None,
                partial,
                elapsed,
                (f"timed out after {timeout}s",),
            )
        finally:
            registry.unregister(process)

    returncode = process.returncode
    elapsed = time.monotonic() - started
    errors = tuple(log_errors(target.harnesses, output)) if returncode == 0 else ()
    return TargetResult(target, returncode, output, elapsed, errors)


def run_targets(
    targets: list[KaniTarget],
    total_workers: int,
    timeout: int,
    env: dict[str, str],
) -> list[TargetResult]:
    scheduled = sorted(targets, key=lambda item: (-len(item.harnesses), item.crate))
    crate_workers, harness_jobs = worker_split(total_workers, len(scheduled))
    registry = ProcessRegistry()

    def handle_signal(signum: int, _frame: object) -> None:
        registry.kill_all()
        raise SystemExit(128 + signum)

    previous_sigterm = signal.signal(signal.SIGTERM, handle_signal)
    previous_sigint = signal.signal(signal.SIGINT, handle_signal)
    try:
        if crate_workers == 1:
            results = [
                run_target(target, harness_jobs, timeout, env, registry) for target in scheduled
            ]
        else:
            with concurrent.futures.ThreadPoolExecutor(max_workers=crate_workers) as pool:
                futures = [
                    pool.submit(run_target, target, harness_jobs, timeout, env, registry)
                    for target in scheduled
                ]
                results = [future.result() for future in futures]
    finally:
        signal.signal(signal.SIGTERM, previous_sigterm)
        signal.signal(signal.SIGINT, previous_sigint)

    order = {target.crate: index for index, target in enumerate(targets)}
    return sorted(results, key=lambda item: order[item.target.crate])


def _positive_int(value: str) -> int:
    try:
        parsed = int(value)
    except ValueError as exc:
        raise argparse.ArgumentTypeError(f"must be a positive integer, got {value!r}") from exc
    if parsed < 1:
        raise argparse.ArgumentTypeError(f"must be a positive integer, got {value!r}")
    return parsed


def _default_workers() -> int:
    raw = os.environ.get("BAUKIT_GATE_WORKERS")
    if raw is None or not raw.strip():
        return DEFAULT_WORKERS
    return _positive_int(raw.strip())


def _default_timeout() -> int:
    raw = os.environ.get("BAUKIT_KANI_TIMEOUT_SECONDS")
    if raw is None or not raw.strip():
        return DEFAULT_TIMEOUT_SECONDS
    return _positive_int(raw.strip())


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("crates", nargs="*", help="workspace crates to verify (default: all)")
    parser.add_argument(
        "-j",
        "--jobs",
        type=_positive_int,
        default=None,
        help="total worker budget (default: BAUKIT_GATE_WORKERS or 4)",
    )
    parser.add_argument(
        "--verus-equivalence",
        action="store_true",
        help="verify the Kani equivalence harnesses under rust/verus/equivalence",
    )
    parser.add_argument(
        "--packages",
        nargs="*",
        default=None,
        help="filter discovered workspace crates to these packages (for affected runs)",
    )
    parser.add_argument(
        "--timeout",
        type=_positive_int,
        default=None,
        help="per-crate timeout in seconds (default: BAUKIT_KANI_TIMEOUT_SECONDS or 1800)",
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=ROOT / "rust",
        help="Rust workspace root directory",
    )
    parser.add_argument(
        "--target-dir",
        type=Path,
        default=None,
        help="optional CARGO_TARGET_DIR override",
    )
    parser.add_argument(
        "--skip-setup",
        action="store_true",
        help="skip flocked `cargo kani --version` check",
    )
    args = parser.parse_args(argv)
    if args.verus_equivalence and (args.crates or args.packages is not None):
        parser.error("--verus-equivalence cannot be combined with crate names or --packages")
    if args.crates and args.packages is not None:
        parser.error("pass crate names or --packages, not both")

    workers = args.jobs if args.jobs is not None else _default_workers()
    timeout = args.timeout if args.timeout is not None else _default_timeout()
    rust_root = args.root.resolve()
    targets = discover_targets(
        rust_root,
        crates=args.crates or None,
        packages=args.packages,
        verus_equivalence=args.verus_equivalence,
    )
    if not targets:
        print("kani: no crate has cfg(kani) harnesses")
        note("checked 0 Kani harnesses")
        return 0

    env = environment_without_counts()
    if args.target_dir is not None:
        env["CARGO_TARGET_DIR"] = str(args.target_dir.resolve())
    if not args.skip_setup:
        kani_setup(env)

    results = run_targets(targets, workers, timeout, env)
    failures = 0
    for result in results:
        crate = result.target.crate
        if result.output:
            print(result.output, end="" if result.output.endswith("\n") else "\n")
        if result.ok:
            count = len(result.target.harnesses)
            print(f"kani: ok {crate} ({count} harnesses, {result.elapsed:.1f}s)")
            note(f"checked {count} Kani harnesses")
        else:
            failures += 1
            if result.returncode not in (0, None):
                print(
                    f"ERROR: {crate}: cargo kani exited {result.returncode}"
                    f" ({result.elapsed:.1f}s)",
                    file=sys.stderr,
                )
            for error in result.errors:
                print(f"ERROR: {crate}: {error}", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
