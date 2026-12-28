#!/usr/bin/env python3
"""The cargo that cargo-mutants calls during a mutation run.

It runs the real cargo from BAUKIT_MUTANTS_CARGO. Around each test run it removes the test
containers of the mutated tree in BAUKIT_MUTANTS_TREE and the networks they created during the
mutation run, which started at the epoch time in BAUKIT_MUTANTS_STARTED. It also drops the test
databases that nothing is connected to on the server in BAUKIT_MUTANTS_POSTGRES, which the mutation
run started for itself. A mutant that fails a test stops the run at once, before the running tests
clean up after themselves, and cargo-mutants stops a test run that times out the same way.

Before each call it copies the outcomes.json that BAUKIT_MUTANTS_OUTCOMES names. cargo-mutants
writes that file again after every mutant, so a kill can leave half of it.
"""

from __future__ import annotations

import os
import shutil
import signal
import sys
from pathlib import Path

from process_runner import start_process
from shared_postgres import drop_leftover_databases, remove_leftover_containers

CARGO_VARIABLE = "BAUKIT_MUTANTS_CARGO"
TREE_VARIABLE = "BAUKIT_MUTANTS_TREE"
STARTED_VARIABLE = "BAUKIT_MUTANTS_STARTED"
POSTGRES_VARIABLE = "BAUKIT_MUTANTS_POSTGRES"
OUTCOMES_VARIABLE = "BAUKIT_MUTANTS_OUTCOMES"
SAVED_SUFFIX = ".saved"
SIGNALLED_EXIT = 128


def runs_tests(arguments: list[str]) -> bool:
    if arguments[:1] == ["test"]:
        return True
    return arguments[:2] == ["nextest", "run"] and "--no-run" not in arguments


def remove_leftovers() -> None:
    tree = Path(os.environ[TREE_VARIABLE])
    remove_leftover_containers(tree, float(os.environ[STARTED_VARIABLE]))
    if server_url := os.environ.get(POSTGRES_VARIABLE):
        drop_leftover_databases(server_url)


def saved_outcomes(outcomes: Path) -> Path:
    return outcomes.with_name(f"{outcomes.name}{SAVED_SUFFIX}")


def save_outcomes() -> None:
    outcomes = Path(os.environ.get(OUTCOMES_VARIABLE, ""))
    if outcomes.is_file():
        staged = outcomes.with_name(f"{outcomes.name}.tmp")
        shutil.copyfile(outcomes, staged)
        staged.replace(saved_outcomes(outcomes))


def main(arguments: list[str]) -> int:
    save_outcomes()
    tests = runs_tests(arguments)
    if tests:
        remove_leftovers()
    # cargo-mutants stops a run with SIGTERM to its process group: cargo gets it too, and this
    # process waits for cargo to end before it removes what the tests left.
    signal.signal(signal.SIGTERM, lambda *_: None)
    with start_process([os.environ[CARGO_VARIABLE], *arguments]) as process:
        status = process.wait()
    if tests:
        remove_leftovers()
    return status if status >= 0 else SIGNALLED_EXIT - status


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
