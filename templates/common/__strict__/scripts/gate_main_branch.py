#!/usr/bin/env python3
"""Compare HEAD with main on the remote, so the gate tests a branch together with main.

Two branches that each pass the gate can break main once both are merged. A full gate run
therefore refuses to start on a HEAD that does not contain main. The fetch updates only
refs/remotes/origin/main: no branch, index, FETCH_HEAD or file changes.

Run as a script, it prints a warning for a single step and always exits 0.
"""

from __future__ import annotations

import contextlib
import enum
import os
import signal
import subprocess
import sys
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path

from process_runner import run_process, start_process

REMOTE = "origin"
TRACKING_REF = "refs/remotes/origin/main"
MERGE_COMMAND = "git merge origin/main"
UNSHALLOW_COMMAND = "git fetch --unshallow origin"
FETCH = (
    "git",
    "fetch",
    "--quiet",
    "--no-tags",
    "--no-prune",
    "--no-write-fetch-head",
    "--no-recurse-submodules",
    "--no-auto-maintenance",
    REMOTE,
    f"+refs/heads/main:{TRACKING_REF}",
)
FETCH_TIMEOUT_SECONDS = 30
# Every way git and ssh ask a person: the terminal, an askpass program, a credential manager window.
NO_PROMPTS = {
    "GIT_TERMINAL_PROMPT": "0",
    "GIT_ASKPASS": "false",
    "SSH_ASKPASS": "false",
    "SSH_ASKPASS_REQUIRE": "force",
    "GCM_INTERACTIVE": "never",
}


class MainState(enum.Enum):
    CONTAINED = "contained"
    BEHIND = "behind"
    UNKNOWN = "unknown"


@dataclass(frozen=True)
class MainCheck:
    state: MainState
    message: str


def unknown(reason: str) -> MainCheck:
    return MainCheck(MainState.UNKNOWN, f"main was not checked: {reason}")


def git(root: Path, *arguments: str) -> subprocess.CompletedProcess:
    return run_process(["git", *arguments], cwd=root, capture_output=True, text=True)


def fetch_error(root: Path, environment: Mapping[str, str], timeout: float) -> str | None:
    """Fetch main into its remote-tracking ref; return why that failed, or None."""
    with start_process(
        list(FETCH),
        cwd=root,
        env={**environment, **NO_PROMPTS, "LC_ALL": "C"},
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        text=True,
        start_new_session=True,
    ) as process:
        try:
            _, errors = process.communicate(timeout=timeout)
        except BaseException as error:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGKILL)
            if isinstance(error, subprocess.TimeoutExpired):
                return f"the fetch took longer than {timeout:g} s"
            raise
    if process.returncode == 0:
        return None
    lines = [line.strip() for line in errors.splitlines() if line.strip()]
    return f"the fetch failed: {lines[0] if lines else f'exit {process.returncode}'}"


def update_error(root: Path, environment: Mapping[str, str], timeout: float) -> str | None:
    """Update the remote-tracking ref of main; return why main cannot be compared, or None."""
    if environment.get("GITHUB_ACTIONS") == "true":
        return "a hosted pull request run already tests the merge result"
    if git(root, "rev-parse", "--git-dir").returncode != 0:
        return "this is not a git repository"
    if git(root, "rev-parse", "--verify", "--quiet", "HEAD^{commit}").returncode != 0:
        return "HEAD has no commit yet"
    if git(root, "remote", "get-url", REMOTE).returncode != 0:
        return f"the repository has no remote {REMOTE}"
    return fetch_error(root, environment, timeout)


def check_main(
    root: Path, environment: Mapping[str, str], timeout: float = FETCH_TIMEOUT_SECONDS
) -> MainCheck:
    if reason := update_error(root, environment, timeout):
        return unknown(reason)
    contained = git(root, "merge-base", "--is-ancestor", TRACKING_REF, "HEAD")
    if contained.returncode == 0:
        return MainCheck(MainState.CONTAINED, "HEAD contains main")
    if contained.returncode != 1:
        return unknown(f"git could not compare HEAD with it: {contained.stderr.strip()}")
    if git(root, "rev-parse", "--is-shallow-repository").stdout.strip() == "true":
        return unknown(f"this shallow clone lacks the history; run: {UNSHALLOW_COMMAND}")
    behind = git(root, "rev-list", "--count", f"HEAD..{TRACKING_REF}").stdout.strip()
    return MainCheck(
        MainState.BEHIND,
        f"HEAD does not contain main, missing commits: {behind}; run: {MERGE_COMMAND}",
    )


def main() -> int:
    check = check_main(Path.cwd(), os.environ)
    if check.state is not MainState.CONTAINED:
        print(f"gate: warning: {check.message}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
