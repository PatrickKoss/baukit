#!/usr/bin/env python3
"""List the Kani harnesses under rust/ with the bounds their doc comments state.

Prints a markdown table (plan ID, crate, harness, bounds). `--check` fails when a Kani harness has
no `Bounds:` line, or when any proof lacks a valid `Guards:` and `Mutant:` line. TLA+ models and the
SMT checks in deploy/platform/lint/policy-smt carry the same lines with repo paths, under a plan id
such as `M-01` or `S-01`. The grammar is in proof_headers.py. `--kani-log CRATE LOG` fails when the
`cargo kani` run in LOG missed a harness of CRATE, or did not reach every `kani::cover!` in it.
`--stale` lists, per model and SMT check, the commits since its `Synced: <sha>` line that touched a
`Guards:` path or a file that emits the model's trace events. It is a report and always exits 0.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

import proof_headers
import proof_kani
from process_runner import run_process
from proof_headers import Proof
from step_count import note

ROOT = Path(__file__).resolve().parents[1]


def table(harnesses: list[Proof]) -> str:
    rows = ["| Plan ID | Crate | Harness | Bounds |", "|---|---|---|---|"]
    for harness in harnesses:
        plan_id = harness.plan_id or "-"
        bounds = harness.bounds or "missing"
        rows.append(f"| {plan_id} | {harness.crate} | `{harness.name}` | {bounds} |")
    return "\n".join(rows)


def check(proofs: list[Proof], misplaced: list[str], root: Path, repo: Path) -> int:
    artifacts = proof_headers.collect_artifacts(repo)
    errors = [
        *misplaced,
        *(error for proof in proofs for error in proof_headers.header_errors(proof, root)),
        *(error for found in artifacts for error in proof_headers.artifact_errors(found, repo)),
    ]
    for error in errors:
        print(f"ERROR: {error}", file=sys.stderr)
    note(f"checked {len(proofs) + len(artifacts)} proof headers")
    print(
        f"list-proofs: {len(proofs)} proofs, {len(artifacts)} models and SMT checks,"
        f" {len(errors)} header errors"
    )
    return 1 if errors else 0


SYNCED = re.compile(r"^\s*(?:\\\*\s?)?Synced: (?P<sha>[0-9a-f]{7,40})\s*$", re.MULTILINE)
RUST_EMITS = ("trace_event!", "protocol_event!", "TraceRecord::new(")
TS_PACKAGE = "@baukit/trace-validation"


def _git(repo: Path, *args: str) -> subprocess.CompletedProcess:
    return run_process(["git", "-C", str(repo), *args], capture_output=True, text=True)


def _emits(path: Path, model: str) -> bool:
    text = path.read_text(encoding="utf-8", errors="replace")
    quoted = f'"{model}"'
    if path.suffix == ".rs":
        return quoted in text and any(call in text for call in RUST_EMITS)
    return TS_PACKAGE in text and ".emit(" in text and (quoted in text or f"'{model}'" in text)


def emitters(repo: Path, artifact_path: str) -> list[str]:
    """Tracked files that emit trace events for a model with a `<Name>Trace.tla`."""
    parts = artifact_path.split("/")
    model = parts[1] if len(parts) > 1 else ""
    if artifact_path != f"models/{model}/{model}.tla":
        return []
    if not (repo / "models" / model / f"{model}Trace.tla").is_file():
        return []
    listed = _git(repo, "ls-files", "--", "*.rs", "*.ts", "*.tsx").stdout.split("\n")
    return [name for name in listed if name and _emits(repo / name, model)]


def _drift(found: proof_headers.Artifact, repo: Path) -> list[str]:
    synced = SYNCED.search((repo / found.path).read_text(encoding="utf-8"))
    if synced is None:
        return [f"{found.path}: no `Synced: <sha>` line"]
    sha = synced["sha"]
    if _git(repo, "rev-parse", "--verify", "--quiet", f"{sha}^{{commit}}").returncode != 0:
        missing = f"Synced {sha} is not in this clone; fetch the full history to list drift"
        return [f"{found.path}: {missing}"]
    paths = sorted({*found.guards, *emitters(repo, found.path)})
    log = _git(repo, "log", "--format=%h %s", f"{sha}..HEAD", "--", *paths)
    commits = [line for line in log.stdout.split("\n") if line]
    if not commits:
        return [f"{found.path}: in sync with {sha}"]
    head = f"{found.path}: {len(commits)} commits since {sha} touched {', '.join(paths)}"
    return [head, *(f"  {commit}" for commit in commits)]


def stale(repo: Path) -> int:
    artifacts = proof_headers.collect_artifacts(repo)
    drifted = 0
    for found in artifacts:
        lines = _drift(found, repo)
        drifted += len(lines) > 1
        print("\n".join(lines))
    print(
        f"list-proofs: {drifted} of {len(artifacts)} models and SMT checks have commits since"
        " `Synced:`"
    )
    return 0


def check_kani_log(harnesses: list[Proof], crate: str, log: str) -> int:
    names = [harness.name for harness in harnesses if harness.crate == crate]
    errors = proof_kani.log_errors(names, Path(log).read_text(encoding="utf-8"))
    for error in errors:
        print(f"ERROR: {crate}: {error}", file=sys.stderr)
    note(f"checked {len(names)} Kani harnesses")
    return 1 if errors else 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check", action="store_true", help="fail on a proof with a missing or stale header"
    )
    parser.add_argument(
        "--kani-log",
        nargs=2,
        metavar=("CRATE", "LOG"),
        help="fail on a harness of CRATE that LOG does not show as verified and reached",
    )
    parser.add_argument(
        "--stale", action="store_true", help="list commits since each model's `Synced:` sha"
    )
    parser.add_argument("--root", type=Path, default=ROOT / "rust")
    parser.add_argument("--repo", type=Path, default=ROOT, help="where models/ and deploy/ live")
    args = parser.parse_args(argv)
    if args.stale:
        return stale(args.repo)
    proofs, misplaced = proof_headers.collect(args.root)
    if args.check:
        return check(proofs, misplaced, args.root, args.repo)
    harnesses = [proof for proof in proofs if proof.is_kani]
    if args.kani_log:
        return check_kani_log(harnesses, *args.kani_log)
    print(table(harnesses))
    return 0


if __name__ == "__main__":
    sys.exit(main())
