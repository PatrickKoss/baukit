#!/usr/bin/env python3
"""Apply each declared `Mutant:` and check that its proof fails.

The proofs run in a copy of the repository under target/proof-mutants of the Cargo workspace, so the
worktree never changes. Every selected proof first runs on unchanged code and must hold. Then each
of its mutants must make it fail. A mutant that does not compile, a proof that matches no test and a
run that times out are errors, and so is a Kani harness with a `kani::cover!` that is missing or not
reached.

A test proof that writes traces runs models/trace-check.sh on them, as the model-traces step does. A
rejected trace is a failed proof. The equivalence tests check the mutants of a Verus twin.
"""

from __future__ import annotations

import argparse
import fcntl
import os
import re
import shutil
import signal
import subprocess
import sys
import time
import tomllib
from dataclasses import dataclass
from enum import Enum
from pathlib import Path

import proof_headers
import proof_kani
from cargo_target import create_target_dir
from process_runner import run_process, start_process
from proof_headers import Mutant, Proof
from step_count import environment_without_counts, note

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_TIMEOUT_SECONDS = 1800
WORKSPACE_TARGET_VARIABLE = "BAUKIT_PROOF_MUTANTS_USE_WORKSPACE_TARGET"
# Relative to the Cargo workspace.
TWINS = Path("verus/src")
EQUIVALENCE = Path("verus/equivalence")
TEST_RESULT = re.compile(
    r"^test (?P<path>\S+)(?: - should panic)? \.\.\. (?P<result>ok|FAILED)$", re.MULTILINE
)
REJECTED_TRACE = re.compile(r"^FAIL .*, got (?:rejected|invalid) at line \d+$", re.MULTILINE)
ERROR_LINES = 15


class Verdict(Enum):
    HOLDS = "holds"
    FAILS = "fails"
    ERROR = "error"


@dataclass(frozen=True)
class Outcome:
    verdict: Verdict
    detail: str = ""


@dataclass(frozen=True)
class Output:
    status: int | None
    stdout: str
    stderr: str

    def error(self, reason: str) -> Outcome:
        if self.status is None:
            return Outcome(Verdict.ERROR, "timed out")
        if "error: could not compile" in self.stderr:
            reason = "does not compile"
        lines = (self.stdout + self.stderr).splitlines()[-ERROR_LINES:]
        return Outcome(Verdict.ERROR, "\n".join([reason, *lines]))


def git(root: Path, *args: str) -> list[str]:
    command = ["git", "-C", str(root), *args]
    result = run_process(command, capture_output=True, text=True, check=True)
    return [line for line in result.stdout.split("\0") if line]


def repository(workspace: Path) -> Path:
    command = ["git", "-C", str(workspace), "rev-parse", "--show-toplevel"]
    return Path(run_process(command, capture_output=True, text=True, check=True).stdout.strip())


def write_newer_than_last_build(path: Path, content: bytes) -> None:
    """Cargo rebuilds only for a source newer than its last build, and a cached build can end in the
    same tick of the clock that stamps files. The system clock is finer than that tick.
    """
    path.write_bytes(content)
    now = time.time_ns()
    os.utime(path, ns=(now, now))


class ScratchCopy:
    """A copy of the repository whose files return to their snapshot before each run."""

    def __init__(self, workspace: Path, work: Path):
        root = repository(workspace)
        self.path = work / "copy"
        self.workspace = self.path / workspace.relative_to(root)
        names = git(root, "ls-files", "-z", "--cached", "--others", "--exclude-standard")
        self.snapshot = {
            name: (root / name).read_bytes() for name in names if (root / name).is_file()
        }

    def restore(self) -> None:
        for path in self.path.rglob("*"):
            if path.is_file() and path.relative_to(self.path).as_posix() not in self.snapshot:
                path.unlink()
        for name, content in self.snapshot.items():
            path = self.path / name
            if path.is_file() and path.read_bytes() == content:
                continue
            path.parent.mkdir(parents=True, exist_ok=True)
            write_newer_than_last_build(path, content)

    def apply(self, mutant: Mutant, offset: int) -> None:
        path = self.workspace / mutant.file
        text = path.read_text(encoding="utf-8")
        mutated = text[:offset] + mutant.new + text[offset + len(mutant.old) :]
        write_newer_than_last_build(path, mutated.encode())


def package_directory(path: Path) -> Path:
    return next(parent for parent in path.parents if (parent / "Cargo.toml").is_file())


def package_name(path: Path) -> str:
    manifest = package_directory(path) / "Cargo.toml"
    return tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]["name"]


def integration_test_target(directory: Path, stem: str) -> tuple[list[str], bool]:
    manifest = directory / "Cargo.toml"
    integration = directory / "tests/integration.rs"
    if stem != "integration" and manifest.is_file() and integration.is_file():
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        autotests = data.get("package", {}).get("autotests", True)
        explicit = {entry.get("name") for entry in data.get("test", ())}
        if not autotests and stem not in explicit:
            return ["--test", "integration"], True
    return ["--test", stem], False


class Runner:
    def __init__(self, copy: ScratchCopy, work: Path, timeout: int):
        self.copy = copy
        self.traces = work / "traces"
        self.timeout = timeout
        target_dir = (
            work.parent if os.environ.get(WORKSPACE_TARGET_VARIABLE) == "1" else work / "build"
        )
        self.environment = {
            **environment_without_counts(),
            "BAUKIT_TRACE_DIR": str(self.traces),
            "CARGO_TARGET_DIR": str(target_dir),
            "CARGO_TERM_COLOR": "never",
            "MISE_TRUSTED_CONFIG_PATHS": str(self.copy.path),
            "TLA2TOOLS_JAR": os.environ.get(
                "TLA2TOOLS_JAR", str(ROOT / ".tools" / "bin" / "tla2tools")
            ),
        }

    def execute(self, command: list[str], directory: Path) -> Output:
        process = start_process(
            command,
            cwd=directory,
            env=self.environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            errors="replace",
            start_new_session=True,
        )
        try:
            stdout, stderr = process.communicate(timeout=self.timeout)
        except subprocess.TimeoutExpired:
            return Output(None, "", "")
        finally:
            if process.returncode is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.communicate()
        return Output(process.returncode, stdout, stderr)

    def prove(self, proof: Proof) -> tuple[Outcome, Output]:
        shutil.rmtree(self.traces, ignore_errors=True)
        self.traces.mkdir(parents=True)
        if proof.is_kani:
            return self.kani(proof)
        outcome, output = self.test(proof)
        if outcome.verdict is Verdict.HOLDS and any(self.traces.rglob("*.ndjson")):
            return self.check_traces(), output
        return outcome, output

    def kani(self, proof: Proof) -> tuple[Outcome, Output]:
        command = ["cargo", "kani", "--all-features", "--harness", proof.name]
        output = self.execute(command, package_directory(proof.path))
        runs = [run for run in proof_kani.parse(output.stdout) if run.name == proof.name]
        if output.status is None or len(runs) != 1:
            return output.error(f"Kani ran {len(runs)} harnesses with this name"), output
        if runs[0].refuted:
            return Outcome(Verdict.FAILS, runs[0].failed_checks[0]), output
        if not runs[0].verified:
            return output.error("Kani gave no verdict on the property"), output
        if runs[0].vacuity:
            return Outcome(Verdict.ERROR, runs[0].vacuity), output
        return Outcome(Verdict.HOLDS), output

    def test(self, proof: Proof) -> tuple[Outcome, Output]:
        workspace = self.copy.workspace
        is_twin = proof.path.is_relative_to(workspace / TWINS)
        directory = workspace / EQUIVALENCE if is_twin else package_directory(proof.path)
        is_integration = proof.path.parent == directory / "tests"
        if is_integration:
            target, consolidated = integration_test_target(directory, proof.path.stem)
            test_filter = proof.name
        else:
            target = ["--lib"]
            consolidated = False
            test_filter = f"{proof.path.stem}::" if is_twin else proof.name
        command = ["cargo", "test", "--all-features", *target, "--", test_filter]
        output = self.execute([*command, "--include-ignored"], directory)
        results = [
            found["result"]
            for found in TEST_RESULT.finditer(output.stdout)
            if is_twin
            or (
                found["path"].rsplit("::", 1)[-1] == proof.name
                and (not consolidated or found["path"].split("::", 1)[0] == proof.path.stem)
            )
        ]
        if output.status is None or not results:
            return output.error("no test result for this proof"), output
        return Outcome(Verdict.FAILS if "FAILED" in results else Verdict.HOLDS), output

    def check_traces(self) -> Outcome:
        models = sorted(str(path) for path in self.traces.iterdir())
        output = self.execute(["sh", "models/trace-check.sh", *models], self.copy.path)
        if output.status == 0:
            return Outcome(Verdict.HOLDS)
        if rejected := REJECTED_TRACE.search(output.stdout):
            return Outcome(Verdict.FAILS, rejected.group())
        return output.error("the trace check gave no verdict")

    def baseline(self, proof: Proof) -> Outcome:
        self.copy.restore()
        return self.prove(proof)[0]

    def mutated(self, proof: Proof, mutant: Mutant) -> Outcome:
        self.copy.restore()
        workspace = self.copy.workspace
        offsets = proof_headers.locate(mutant, proof.guards, workspace)
        if len(offsets) != 1:
            return Outcome(Verdict.ERROR, f"mutant text occurs {len(offsets)} times")
        self.copy.apply(mutant, offsets[0])
        outcome, output = self.prove(proof)
        package = package_name(workspace / mutant.file)
        if outcome.verdict is not Verdict.ERROR and f"Compiling {package} " not in output.stderr:
            return Outcome(Verdict.ERROR, f"cargo did not rebuild {package} with the mutant")
        return outcome


def touched(proof: Proof, copy: ScratchCopy, changed: set[str]) -> bool:
    spans = [
        span.path for guard in proof.guards for span in proof_headers.resolve(guard, copy.workspace)
    ]
    return any(path.relative_to(copy.path).as_posix() in changed for path in [proof.path, *spans])


def changed_files(root: Path, base: str) -> set[str]:
    return {
        *git(root, "diff", "-z", "--name-only", "--no-renames", "--merge-base", base),
        *git(root, "ls-files", "-z", "--others", "--exclude-standard"),
    }


def report(label: str, started: float, detail: str) -> None:
    print(
        f"{label} ({time.monotonic() - started:.0f}s){': ' if detail else ''}{detail}", flush=True
    )


def run_proofs(runner: Runner, proofs: list[Proof]) -> int:
    """The number of proofs without a baseline plus the number of mutants not caught."""
    failures = 0
    holding = []
    for proof in proofs:
        started = time.monotonic()
        outcome = runner.baseline(proof)
        if outcome.verdict is Verdict.HOLDS:
            holding.append(proof)
            report(f"holds {proof.plan_id} {proof.name}", started, "")
        else:
            failures += 1
            detail = f"{outcome.verdict.value} without a mutant. {outcome.detail}"
            report(f"ERROR {proof.plan_id} {proof.name}", started, detail)
    for proof in holding:
        for mutant in proof.mutants:
            started = time.monotonic()
            outcome = runner.mutated(proof, mutant)
            labels = {Verdict.FAILS: "caught", Verdict.HOLDS: "SURVIVED", Verdict.ERROR: "ERROR"}
            failures += outcome.verdict is not Verdict.FAILS
            change = f"`{mutant.old}` -> `{mutant.new}`"
            label = f"{labels[outcome.verdict]} {proof.plan_id} {proof.name} {change}"
            report(label, started, outcome.detail)
    return failures


def proof_labels(workspace: Path) -> set[str]:
    return {
        f"{proof.path.relative_to(workspace)} {proof.name}"
        for proof in proof_headers.collect(workspace)[0]
    }


def parse_shard(spec: str) -> tuple[int, int]:
    index_str, separator, total_str = spec.partition("/")
    if not separator or "/" in total_str or not index_str.isdigit() or not total_str.isdigit():
        raise SystemExit(f"proof-mutants: invalid --shard {spec!r}; expected K/N with 1 <= K <= N")
    index, total = int(index_str), int(total_str)
    if total < 1 or index < 1 or index > total:
        raise SystemExit(f"proof-mutants: invalid --shard {spec!r}; expected 1 <= K <= N")
    return index, total


def select(arguments: argparse.Namespace, proofs: list[Proof], copy: ScratchCopy) -> list[Proof]:
    if arguments.changed_since:
        changed = changed_files(repository(arguments.root), arguments.changed_since)
        return [proof for proof in proofs if touched(proof, copy, changed)]
    wanted = set(arguments.proofs)
    unknown = wanted - {proof.name for proof in proofs} - {proof.plan_id for proof in proofs}
    if unknown:
        raise SystemExit(f"proof-mutants: no proof is called {', '.join(sorted(unknown))}")
    selected = [proof for proof in proofs if not wanted or wanted & {proof.name, proof.plan_id}]
    if arguments.shard:
        index, total = parse_shard(arguments.shard)
        ordered = sorted(selected, key=lambda proof: (proof.plan_id, proof.name))
        selected = ordered[index - 1 :: total]
    return selected


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("proofs", nargs="*", help="proof names or plan ids, default every proof")
    parser.add_argument(
        "--changed-since",
        metavar="BASE",
        help="only proofs whose file or guarded files differ from the merge base with BASE",
    )
    parser.add_argument(
        "--shard",
        metavar="K/N",
        help="run only shard K of N (1-indexed) of the selected proofs",
    )
    parser.add_argument("--timeout", type=int, default=DEFAULT_TIMEOUT_SECONDS, help="per run")
    parser.add_argument(
        "--root", type=Path, default=ROOT / "rust", help="the Cargo workspace directory"
    )
    arguments = parser.parse_args(argv)
    if arguments.proofs and arguments.changed_since:
        parser.error("name proofs or pass --changed-since, not both")
    if arguments.shard and arguments.changed_since:
        parser.error("pass --shard or --changed-since, not both")
    arguments.root = arguments.root.resolve()
    work = create_target_dir(arguments.root / "target") / "proof-mutants"
    work.mkdir(parents=True, exist_ok=True)
    with (work / "lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        copy = ScratchCopy(arguments.root, work)
        copy.restore()
        copied = proof_headers.collect(copy.workspace)[0]
        if missing := proof_labels(arguments.root) - proof_labels(copy.workspace):
            names = "\n".join(sorted(missing))
            raise SystemExit(f"proof-mutants: git ignores these proofs:\n{names}")
        proofs = select(arguments, copied, copy)
        failures = run_proofs(Runner(copy, work, arguments.timeout), proofs)
        copy.restore()
    if proofs or not arguments.changed_since:
        note(f"checked {len(proofs)} proofs")
    else:
        note("empty the branch touches no proof and no guarded file")
    print(f"proof-mutants: {len(proofs)} proofs, {failures} failures")
    return 1 if failures else 0


if __name__ == "__main__":
    # The gate stops a step with SIGTERM. Exit through `finally`, which kills the running proof.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(128 + signal.SIGTERM))
    sys.exit(main())
