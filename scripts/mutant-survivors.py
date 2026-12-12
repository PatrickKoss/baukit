#!/usr/bin/env python3
"""Apply the survivor policy to cargo-mutants and Stryker results.

A survivor is a mutant no test caught: `MissedMutant` from cargo-mutants, `Survived` or
`NoCoverage` from Stryker. A survivor fails the run when its file holds a function that a proof
guards (`Guards:` in a proof header, see proof_headers.py) or lies under a `kernels/` directory.
Every other survivor is listed and passes, and so is every timeout.
"""

from __future__ import annotations

import argparse
import json
import sys
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

import proof_headers

ROOT = Path(__file__).resolve().parents[1]
CARGO_SURVIVED = {"MissedMutant"}
STRYKER_SURVIVED = {"Survived", "NoCoverage"}
TIMED_OUT = {"Timeout"}
KERNELS = "kernels"


@dataclass(frozen=True)
class Survivor:
    path: str
    line: int
    description: str


def cargo_survivors(
    outcomes: dict, workspace: str, summaries: set[str] = CARGO_SURVIVED
) -> list[Survivor]:
    """Survivors in a cargo-mutants `outcomes.json`; paths become relative to the repository."""
    survivors = []
    for outcome in outcomes.get("outcomes", []):
        mutant = outcome.get("scenario", {})
        if not isinstance(mutant, dict) or outcome.get("summary") not in summaries:
            continue
        details = mutant.get("Mutant", {})
        path = PurePosixPath(workspace, details.get("file", "")).as_posix()
        line = details.get("span", {}).get("start", {}).get("line", 0)
        survivors.append(Survivor(path, line, details.get("name", "")))
    return survivors


def stryker_survivors(
    report: dict, package: str, statuses: set[str] = STRYKER_SURVIVED
) -> list[Survivor]:
    """Survivors in a Stryker `mutation.json`; paths become relative to the repository."""
    survivors = []
    for name, entry in report.get("files", {}).items():
        path = PurePosixPath(package, name).as_posix()
        for mutant in entry.get("mutants", []):
            if mutant.get("status") not in statuses:
                continue
            line = mutant.get("location", {}).get("start", {}).get("line", 0)
            description = f"{mutant.get('mutatorName', '')}: {mutant.get('replacement', '')}"
            survivors.append(Survivor(path, line, f"{mutant.get('status')} {description}"))
    return survivors


def guarded_files(root: Path, workspaces: list[str]) -> set[str]:
    """Repository-relative paths of the files that hold a function some proof guards."""
    guarded = set()
    for workspace in workspaces:
        tree = root / workspace
        proofs, _ = proof_headers.collect(tree)
        for proof in proofs:
            for guard in proof.guards:
                guarded.update(
                    span.path.relative_to(root).as_posix()
                    for span in proof_headers.resolve(guard, tree)
                )
    return guarded


def blocks(survivor: Survivor, guarded: set[str]) -> bool:
    return survivor.path in guarded or KERNELS in PurePosixPath(survivor.path).parts[:-1]


def split_source(value: str) -> tuple[str, Path]:
    prefix, separator, path = value.partition("=")
    if not separator:
        raise argparse.ArgumentTypeError(f"expected PREFIX=FILE, got {value}")
    return prefix, Path(path)


def collect(
    arguments: argparse.Namespace,
    cargo: set[str] = CARGO_SURVIVED,
    stryker: set[str] = STRYKER_SURVIVED,
) -> list[Survivor]:
    survivors = []
    for workspace, path in arguments.cargo:
        if path.is_file():
            survivors += cargo_survivors(json.loads(path.read_text()), workspace, cargo)
    for package, path in arguments.stryker:
        if path.is_file():
            survivors += stryker_survivors(json.loads(path.read_text()), package, stryker)
    return survivors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument(
        "--cargo",
        type=split_source,
        action="append",
        default=[],
        metavar="WORKSPACE=OUTCOMES",
        help="cargo-mutants outcomes.json of the Cargo workspace WORKSPACE (rust or cli)",
    )
    parser.add_argument(
        "--stryker",
        type=split_source,
        action="append",
        default=[],
        metavar="PACKAGE=REPORT",
        help="Stryker mutation.json of the package directory PACKAGE",
    )
    arguments = parser.parse_args(argv)
    survivors = collect(arguments)
    guarded = guarded_files(arguments.root, sorted({workspace for workspace, _ in arguments.cargo}))
    blocking = [survivor for survivor in survivors if blocks(survivor, guarded)]
    for survivor in survivors:
        label = "BLOCKS" if survivor in blocking else "survived"
        print(f"{label} {survivor.path}:{survivor.line}: {survivor.description}")
    timeouts = collect(arguments, TIMED_OUT, TIMED_OUT)
    for timeout in timeouts:
        print(f"timeout {timeout.path}:{timeout.line}: {timeout.description}")
    print(
        f"mutant-survivors: {len(survivors)} survived, {len(blocking)} in proof or kernel files, "
        f"{len(timeouts)} timed out"
    )
    return 1 if blocking else 0


if __name__ == "__main__":
    sys.exit(main())
