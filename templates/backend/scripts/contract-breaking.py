#!/usr/bin/env python3
"""Report the breaking changes of the OpenAPI document since the last release tag.

oasdiff compares `[openapi] schema` at the newest `v*` tag below HEAD with the working tree.
Without a tag it compares with the merge base with `origin/main`, or with the first parent when
HEAD is on `main`. While the backend version is 0.x and `[release] live` is unset, a breaking
change is reported and passes. From 1.0, or once the product is live, it fails unless an
`[openapi] breaking_waivers` entry names its oasdiff rule id and operation, with a reason and a
date. oasdiff installs into .tools/bin on first use.
"""

from __future__ import annotations

import argparse
import hashlib
import platform
import re
import sys
import tarfile
import tempfile
import tomllib
from dataclasses import dataclass
from datetime import date
from pathlib import Path

from process_runner import run_process
from step_count import note

ROOT = Path(__file__).resolve().parents[1]
OASDIFF_VERSION = "1.43.0"
OASDIFF_URL = "https://github.com/oasdiff/oasdiff/releases/download/v{version}/oasdiff_{version}_{platform}.tar.gz"
OASDIFF_SHA256 = {
    "linux_amd64": "bbea2c3c731e5f68fca65d459a239cc8cd55b2e9a0b67322c001c0c2d1ffb4c5",
    "linux_arm64": "486ec62e9bbd2c8e4f4223c873f5bac8348440bfb25e8c0b3cb8046e25745817",
    "darwin_all": "fa712c8034ed9acef1c38c14210369e1e5713ba7d9baadc2a94bf95a99973455",
}
# oasdiff breaking: 0 nothing at --fail-on level, 1 breaking changes found.
OASDIFF_CLEAN, OASDIFF_BREAKING = 0, 1
# A `--format singleline` line: "error at FILE, in API GET /items <text> [rule-id]. "
CHANGE = re.compile(r"in API (?P<operation>[A-Z]+ \S+) .*\[(?P<id>[a-z0-9-]+)\]")
VERSION = re.compile(r'^version\s*=\s*"(?P<version>[^"]+)"', re.MULTILINE)


@dataclass(frozen=True)
class Waiver:
    id: str
    operation: str
    reason: str
    date: str

    def covers(self, change: str) -> bool:
        match = CHANGE.search(change)
        return bool(match) and (match["id"], match["operation"]) == (self.id, self.operation)


def waivers(manifest: dict) -> list[Waiver]:
    found = []
    for entry in manifest.get("openapi", {}).get("breaking_waivers", []):
        waiver = Waiver(
            **{key: str(entry.get(key, "")) for key in ("id", "operation", "reason", "date")}
        )
        if not (waiver.id and waiver.operation and waiver.reason.strip()):
            raise SystemExit(f"contract-breaking: waiver {entry} needs id, operation and reason")
        try:
            date.fromisoformat(waiver.date)
        except ValueError:
            raise SystemExit(
                f"contract-breaking: waiver {waiver.id} needs date = YYYY-MM-DD"
            ) from None
        found.append(waiver)
    return found


def enforced(manifest: dict, version: str) -> str | None:
    """Why a breaking change fails, or None while the product may still break its API."""
    if manifest.get("release", {}).get("live", False):
        return "[release] live is set"
    if not version.startswith("0."):
        return f"the backend version is {version}"
    return None


def verdict(changes: list[str], manifest: dict, version: str) -> tuple[list[str], int]:
    """The report lines and the exit code for the breaking `changes` oasdiff found."""
    if not changes:
        return ["contract-breaking: no breaking changes"], 0
    reason = enforced(manifest, version)
    known = waivers(manifest)
    lines, unwaived = [], 0
    for change in changes:
        waiver = next((waiver for waiver in known if waiver.covers(change)), None)
        if waiver:
            lines.append(f"waived ({waiver.date}: {waiver.reason}) {change}")
        else:
            unwaived += 1
            lines.append(f"breaking {change}")
    if unwaived == 0:
        lines.append("contract-breaking: every breaking change is waived")
        return lines, 0
    if reason is None:
        lines.append(
            f"contract-breaking: {unwaived} unwaived; reported only during 0.x before going live"
        )
        return lines, 0
    lines.append(f"contract-breaking: {unwaived} unwaived breaking changes fail because {reason}")
    return lines, 1 if unwaived else 0


def git(*args: str) -> str:
    return run_process(["git", *args], cwd=ROOT, capture_output=True, text=True, check=True).stdout


def git_optional(*args: str) -> str:
    result = run_process(["git", *args], cwd=ROOT, capture_output=True, text=True)
    return result.stdout.strip() if result.returncode == 0 else ""


def last_tag() -> str:
    tags = git("tag", "--list", "v[0-9]*", "--merged", "HEAD", "--sort=-v:refname")
    return next(iter(tags.split()), "")


def default_base() -> str:
    tag = last_tag()
    if tag:
        return tag
    head = git_optional("rev-parse", "--verify", "--quiet", "HEAD")
    branch = git_optional("symbolic-ref", "--short", "HEAD")
    if branch != "main":
        merge_base = git_optional("merge-base", "HEAD", "origin/main")
        if merge_base and merge_base != head:
            return merge_base
    return git_optional("rev-parse", "--verify", "--quiet", "HEAD^")


def oasdiff_platform() -> str:
    system, machine = platform.system().lower(), platform.machine().lower()
    if system == "darwin":
        return "darwin_all"
    return f"linux_{'arm64' if machine in {'aarch64', 'arm64'} else 'amd64'}"


def install_oasdiff(tools: Path) -> Path:
    binary = tools / "bin" / f"oasdiff-{OASDIFF_VERSION}"
    if binary.is_file():
        return binary
    target = oasdiff_platform()
    url = OASDIFF_URL.format(version=OASDIFF_VERSION, platform=target)
    with tempfile.TemporaryDirectory() as work:
        archive = Path(work) / "oasdiff.tar.gz"
        run_process(
            [
                "curl",
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--output",
                str(archive),
                url,
            ],
            check=True,
        )
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        if digest != OASDIFF_SHA256[target]:
            raise SystemExit(
                f"contract-breaking: oasdiff has sha256 {digest}, expected {OASDIFF_SHA256[target]}"
            )
        with tarfile.open(archive) as bundle:
            member = bundle.extractfile("oasdiff")
            if member is None:
                raise SystemExit("contract-breaking: the oasdiff archive holds no oasdiff binary")
            binary.parent.mkdir(parents=True, exist_ok=True)
            binary.write_bytes(member.read())
    binary.chmod(0o755)
    return binary


def breaking_changes(oasdiff: str, base: Path, revision: Path) -> list[str]:
    command = [
        oasdiff,
        "breaking",
        str(base),
        str(revision),
        "--format",
        "singleline",
        "--fail-on",
        "WARN",
        "--color",
        "never",
    ]
    result = run_process(command, capture_output=True, text=True)
    if result.returncode not in {OASDIFF_CLEAN, OASDIFF_BREAKING}:
        raise SystemExit(f"contract-breaking: oasdiff exited {result.returncode}: {result.stderr}")
    return [line.strip() for line in result.stdout.splitlines() if CHANGE.search(line)]


def with_named_sides(change: str, released: Path, base: str, schema: str) -> str:
    """Names the released side `BASE:SCHEMA` and the working tree side by its repo-relative path."""
    return change.replace(str(released), f"{base}:{schema}").replace(str(ROOT / schema), schema)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--base",
        help=(
            "git revision to compare with; defaults to the newest v* tag, "
            "origin/main merge base, or HEAD^"
        ),
    )
    parser.add_argument(
        "--oasdiff", help="oasdiff binary; defaults to the pinned one in .tools/bin"
    )
    arguments = parser.parse_args(argv)
    manifest = tomllib.loads((ROOT / "baukit.toml").read_text(encoding="utf-8"))
    schema = manifest["openapi"]["schema"]
    cargo = (ROOT / "backend" / "Cargo.toml").read_text(encoding="utf-8")
    version_match = VERSION.search(cargo)
    if version_match is None:
        raise SystemExit("contract-breaking: backend/Cargo.toml declares no version")
    base = arguments.base or default_base()
    if not base:
        reason = enforced(manifest, version_match["version"])
        note("empty no release tag, origin/main merge base, or parent commit to compare with")
        if reason is None:
            print(
                "contract-breaking: no release tag, origin/main merge base, or parent commit "
                "below HEAD; nothing to compare"
            )
            return 0
        print(
            "contract-breaking: cannot compare OpenAPI changes because there is no release tag, "
            f"origin/main merge base, or parent commit below HEAD, and {reason}; "
            "fetch the git history (e.g. fetch-depth: 0) or push a v* release tag"
        )
        return 1
    exists = run_process(
        ["git", "cat-file", "-e", f"{base}:{schema}"], cwd=ROOT, capture_output=True
    )
    if exists.returncode != 0:
        print(f"contract-breaking: {schema} is new since {base}; nothing to compare")
        note(f"empty the schema is new since {base}")
        return 0
    oasdiff = arguments.oasdiff or str(install_oasdiff(ROOT / ".tools"))
    with tempfile.TemporaryDirectory() as work:
        released = Path(work) / "released.json"
        released.write_text(git("show", f"{base}:{schema}"))
        changes = [
            with_named_sides(change, released, base, schema)
            for change in breaking_changes(oasdiff, released, ROOT / schema)
        ]
    print(f"contract-breaking: {schema} since {base}")
    note("checked 1 OpenAPI schemas")
    lines, status = verdict(changes, manifest, version_match["version"])
    for line in lines:
        print(line)
    return status


if __name__ == "__main__":
    sys.exit(main())
