#!/usr/bin/env python3
"""List the Kani harnesses under rust/ with the bounds their doc comments state.

Prints a markdown table (plan ID, crate, harness, bounds). `--check` fails when a Kani harness has
no `Bounds:` line, or when any proof lacks a valid `Guards:` and `Mutant:` line. TLA+ models and the
SMT checks in deploy/platform/lint/policy-smt carry the same lines with repo paths, under a plan id
such as `M-01` or `S-01`. The grammar is in proof_headers.py. `--kani-log CRATE LOG` fails when the
`cargo kani` run in LOG missed a harness of CRATE, or did not reach every `kani::cover!` in it.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

import proof_headers
import proof_kani
from proof_headers import Proof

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
    print(
        f"list-proofs: {len(proofs)} proofs, {len(artifacts)} models and SMT checks,"
        f" {len(errors)} header errors"
    )
    return 1 if errors else 0


def check_kani_log(harnesses: list[Proof], crate: str, log: str) -> int:
    names = [harness.name for harness in harnesses if harness.crate == crate]
    errors = proof_kani.log_errors(names, Path(log).read_text(encoding="utf-8"))
    for error in errors:
        print(f"ERROR: {crate}: {error}", file=sys.stderr)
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
    parser.add_argument("--root", type=Path, default=ROOT / "rust")
    parser.add_argument("--repo", type=Path, default=ROOT, help="where models/ and deploy/ live")
    args = parser.parse_args(argv)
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
