"""What the step `images` reads, for its key in the result cache.

`scripts/backend-image-inputs.py --list` prints the files the image build and its smoke test read.
The step keeps the whole tracked tree as its inputs when that script is missing or cannot tell. It
also does when a script of the product replaces `step_images` or the Dockerfile copies a path that
git does not track, because nothing here knows what that step reads or what the path is made from.
`[quality.cache] image_inputs` names those files, and then they count together with the list.
"""

from __future__ import annotations

import re
import shlex
import sys
from collections.abc import Callable, Iterable, Mapping
from pathlib import Path

from gate_results import BASE_VARIABLE, SCOPE_VARIABLES, StepReads, cache_settings
from process_runner import run_process

IMAGES_STEP = "images"
LIST_SCRIPT = "scripts/backend-image-inputs.py"
UNTRACKED_COPY_EXIT = 3
STEP_SCOPE = frozenset({"BAUKIT_GATE_MODE", BASE_VARIABLE})
STEP_NAME = re.compile(r"\bstep_images\b")

Matches = Callable[[str, str], bool]


def own_step(tracked: Iterable[str], gate_script: str) -> str | None:
    """The shell script beside the gate script that names `step_images`."""
    gate_files = {Path(word).as_posix() for word in shlex.split(gate_script)}
    for path in sorted(tracked):
        if not path.endswith(".sh") or path in gate_files or not Path(path).is_file():
            continue
        if STEP_NAME.search(Path(path).read_text(encoding="utf-8", errors="replace")):
            return path
    return None


def listed_files(origins_named: bool) -> tuple[frozenset[str], str | None]:
    """The files the script lists, or why its list is not enough."""
    if not Path(LIST_SCRIPT).is_file():
        return frozenset(), f"{LIST_SCRIPT} is missing"
    result = run_process(
        [sys.executable, LIST_SCRIPT, "--list"], capture_output=True, text=True, check=False
    )
    files = frozenset(result.stdout.splitlines())
    reason = (result.stderr.strip().splitlines() or ["it printed nothing"])[-1]
    if result.returncode == UNTRACKED_COPY_EXIT and files:
        if origins_named:
            return files, None
        return frozenset(), f"{reason}, and quality.cache.image_inputs is not set"
    if result.returncode != 0 or not files:
        return frozenset(), f"{LIST_SCRIPT} --list failed: {reason}"
    return files, None


def image_reads(
    steps: Iterable[str],
    tracked: Iterable[str],
    *,
    settings: dict,
    script: str,
    matches: Matches,
) -> tuple[Mapping[str, StepReads], list[str]]:
    """The reads of `images`, or no entry and the reason why the whole tree counts."""
    if IMAGES_STEP not in set(steps):
        return {}, []
    tracked = list(tracked)
    own = own_step(tracked, script)
    globs = cache_settings(settings).get("image_inputs")
    files, problem = listed_files(origins_named=globs is not None)
    if problem is None and own is not None and globs is None:
        problem = f"{own} replaces step_images and quality.cache.image_inputs is not set"
    if problem is not None:
        return {}, [f"cache: {IMAGES_STEP} counts every tracked file as its input, {problem}"]
    extra = {path for path in tracked if any(matches(glob, path) for glob in globs or [])}
    scope = STEP_SCOPE if own is None else SCOPE_VARIABLES
    return {IMAGES_STEP: StepReads(files | extra, scope)}, []
