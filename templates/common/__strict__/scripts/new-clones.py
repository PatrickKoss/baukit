#!/usr/bin/env python3
"""Fail on code clones the branch added: new-clones.py BASE JSCPD [JSCPD_OPTION...]

jscpd reports a clone as new when its text is not in the base, so editing an old clone makes it new.
This check also requires that the branch added at least half of the lines of one copy. A line that a
commit in .git-blame-ignore-revs reformatted counts for the commit that last changed it before.
The files in openapi.consumers of baukit.toml are generated, so they never count.
"""

import json
import re
import sys
import tempfile
import tomllib
from pathlib import Path

from process_runner import run_process
from step_count import note

ADDED_SHARE = 0.5
HUNK = re.compile(r"^@@ -\S+ \+(\d+)(?:,(\d+))? @@")
BLAME_HEADER = re.compile(r"^[0-9a-f]{40,64} \d+ (\d+)")
IGNORE_REVS = ".git-blame-ignore-revs"
MANIFEST = "baukit.toml"
JSCPD_CONFIG = ".jscpd.json"


def git(*arguments):
    command = ["git", "-c", "core.quotepath=off", *arguments]
    return run_process(command, check=True, capture_output=True, text=True).stdout


def branch_lines(base, root, path):
    """Lines of `path` that blame, skipping the revisions in IGNORE_REVS, puts on the branch."""
    blame = git(
        "-C",
        str(root),
        "blame",
        "--line-porcelain",
        "--ignore-revs-file",
        str(root / IGNORE_REVS),
        "--contents",
        str(path),
        f"{base}..",
        "--",
        str(path.relative_to(root)),
    )
    lines, number, boundary = set(), 0, False
    for line in blame.splitlines():
        if line.startswith("\t"):
            if not boundary:
                lines.add(number)
        elif match := BLAME_HEADER.match(line):
            number, boundary = int(match[1]), False
        elif line == "boundary":
            boundary = True
    return lines


def without_ignored_revs(base, root, added):
    """Drops the lines whose last change outside IGNORE_REVS is in the base."""
    if not (root / IGNORE_REVS).is_file():
        return added
    committed = {
        root / name
        for name in git("-C", str(root), "ls-tree", "-r", "--name-only", "HEAD").splitlines()
    }
    return {
        path: lines & branch_lines(base, root, path) if lines and path in committed else lines
        for path, lines in added.items()
    }


def added_lines(base, root):
    added = {}
    path = None
    diff = git(
        "-C",
        str(root),
        "diff",
        "-M",
        "-U0",
        "--no-color",
        "--no-ext-diff",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        base,
    )
    for line in diff.splitlines():
        if line.startswith("+++ "):
            path = root / line.removeprefix("+++ b/").rstrip("\t")
        elif match := HUNK.match(line):
            start, count = int(match[1]), int(match[2] or 1)
            added.setdefault(path, set()).update(range(start, start + count))
    added = without_ignored_revs(base, root, added)
    for name in git("-C", str(root), "ls-files", "--others", "--exclude-standard").splitlines():
        path = root / name
        added[path] = set(range(1, len(path.read_bytes().splitlines()) + 1))
    return added


def generated_clients():
    manifest = Path(MANIFEST)
    if not manifest.is_file():
        return []
    openapi = tomllib.loads(manifest.read_text()).get("openapi", {})
    single = [openapi["typescript"]] if "typescript" in openapi else []
    return openapi.get("consumers") or single


def ignore_options():
    """jscpd drops the config's ignore list when it gets --ignore, so this passes that list too."""
    clients = generated_clients()
    if not clients:
        return []
    config = Path(JSCPD_CONFIG)
    configured = json.loads(config.read_text()).get("ignore", []) if config.is_file() else []
    return [part for glob in [*configured, *clients] for part in ("--ignore", glob)]


def scan(base, jscpd, options):
    with tempfile.TemporaryDirectory() as output:
        command = [
            jscpd,
            ".",
            "--no-tips",
            "--absolute",
            "--fail-on-empty",
            "--reporters",
            "json",
            "--output",
            output,
        ]
        command += ["--baseline-from-ref", base, *ignore_options(), *options]
        result = run_process(command, capture_output=True, text=True)
        if result.returncode != 0:
            sys.exit(f"new-clones: jscpd failed\n{result.stdout}{result.stderr}")
        report = json.loads((Path(output) / "jscpd-report.json").read_text())
        note(f"checked {report['statistics']['total']['sources']} source files")
        return report["duplicates"]


def text(clone):
    return "".join(clone["fragment"].split())


def is_added(side, added):
    lines = range(side["start"], side["end"] + 1)
    changed = added.get(Path(side["name"]).resolve(), set())
    return sum(line in changed for line in lines) >= ADDED_SHARE * len(lines)


def new_clones(clones, added):
    # With a third copy of an old clone, jscpd may mark either pair as the new one.
    new_texts = {text(clone) for clone in clones if clone["isNew"]}
    for clone in clones:
        sides = clone["firstFile"], clone["secondFile"]
        if text(clone) in new_texts and any(is_added(side, added) for side in sides):
            yield sides


def main():
    base, jscpd, *options = sys.argv[1:]
    root = Path(git("rev-parse", "--show-toplevel").strip()).resolve()
    found = list(new_clones(scan(base, jscpd, options), added_lines(base, root)))
    for sides in found:
        places = (
            f"{Path(side['name']).resolve().relative_to(root)}:{side['start']}-{side['end']}"
            for side in sides
        )
        print("new clone: " + " and ".join(places))
    if found:
        sys.exit(
            f"new-clones: the branch adds {len(found)} clones. Move the shared code into one place."
        )


if __name__ == "__main__":
    main()
