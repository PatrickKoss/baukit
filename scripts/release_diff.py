#!/usr/bin/env python3
"""Compare the working tree with the previous release.

Part (a) decodes each side's wire vectors under fixtures/ with the other side's code: the
previous release runs its vector tests against the current fixtures, and the current code
runs its vector tests against the previous fixtures. A format that fails is a wire break,
and the run fails unless a CHANGELOG of a crate or package that owns the format gained a
`Breaking:` line naming it since the previous release.

Part (b) renders the combined fixture product with both CLIs and reports the changed files.
It never fails the run. Each product depends on its own side's checkout, because a release commit
carries a version that no registry has yet.

Both sides are git worktrees under .release-diff/, removed when the run ends.
"""

from __future__ import annotations

import argparse
import hashlib
import os
import re
import shutil
import sys
import tempfile
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

from process_runner import run_process
from step_count import note

ROOT = Path(__file__).resolve().parents[1]
WORK_DIR_NAME = ".release-diff"
SIDES = ("previous", "current")
FIXTURE_NAME = "release-diff-fixture"
RENDER_FLAGS = ("--backend", "--mobile", "--web", "--mcp", "--auth", "oidc")
TAG_PATTERN = re.compile(r"^v(\d+)\.(\d+)\.(\d+)$")
CARGO_RESULT = re.compile(r"test result: \w+\. (\d+) passed")
VITEST_RESULT = re.compile(r"Tests\s+(?:\d+ failed \| )?(\d+) passed")
BREAKING_LINE = re.compile(r"^\s*[-*]?\s*(?:Breaking:|\*\*Breaking(?::\*\*|\*\*:))", re.IGNORECASE)


@dataclass(frozen=True)
class RustCheck:
    crate: str
    args: tuple[str, ...]
    source: str


@dataclass(frozen=True)
class TsCheck:
    package: str
    test_file: str


@dataclass(frozen=True)
class WireFormat:
    name: str
    family: str
    rust: tuple[RustCheck, ...] = ()
    ts: tuple[TsCheck, ...] = ()
    aliases: tuple[str, ...] = ()

    def owner_changelogs(self) -> list[str]:
        crates = {f"rust/crates/{check.crate}/CHANGELOG.md" for check in self.rust}
        packages = {f"typescript/packages/{check.package}/CHANGELOG.md" for check in self.ts}
        return sorted(crates | packages)

    def names(self) -> list[str]:
        return [self.name, f"fixtures/{self.family}", *self.aliases]


def rust_test(crate: str, target: str) -> RustCheck:
    return RustCheck(crate, ("--test", target), f"rust/crates/{crate}/tests/{target}.rs")


def rust_unit(crate: str, module: str, source: str, skip: tuple[str, ...] = ()) -> RustCheck:
    skipped = tuple(argument for name in skip for argument in ("--skip", f"{module}::{name}"))
    return RustCheck(crate, ("--lib", "--", module, *skipped), f"rust/crates/{crate}/src/{source}")


def ts(package: str, test_file: str) -> TsCheck:
    return TsCheck(package, f"src/{test_file}")


FORMATS: tuple[WireFormat, ...] = (
    WireFormat(
        "event envelope",
        "events",
        rust=(rust_test("baukit-events", "fixtures"),),
        ts=(ts("events", "index.test.ts"),),
    ),
    WireFormat(
        "sync pull pass",
        "sync",
        rust=(rust_unit("baukit-sync", "horizon::tests", "horizon.rs"),),
        ts=(
            ts("sync-client", "pull-pass.test.ts"),
            ts("sync-client", "hlc-generated-vectors.test.ts"),
        ),
        aliases=("pull page",),
    ),
    WireFormat(
        "suite protocol",
        "suite-events",
        rust=(
            rust_unit(
                "baukit-suite",
                "domain::tests",
                "domain/tests.rs",
                skip=("fixture_checksums_pin_every_json_file",),
            ),
            rust_unit("baukit-suite", "config::tests", "config.rs"),
            rust_test("baukit-suite", "compose"),
        ),
        ts=(ts("suite-client", "error-codes.test.ts"), ts("suite-client", "peers.test.ts")),
        aliases=("suite event",),
    ),
    WireFormat(
        "suite tickets and return URLs",
        "suite",
        ts=(ts("suite-client", "generated-vectors.test.ts"),),
    ),
    WireFormat("audit", "audit", rust=(rust_test("baukit-audit", "vectors"),)),
    WireFormat(
        "data subject",
        "data-subject",
        rust=(
            rust_test("baukit-data-subject", "wire"),
            rust_test("baukit-data-subject", "portable_export"),
            rust_test("baukit-data-subject", "receipts"),
        ),
    ),
    WireFormat(
        "egress address policy",
        "egress",
        rust=(rust_test("baukit-egress", "address_policy_vectors"),),
    ),
    WireFormat(
        "entitlement ticket",
        "entitlement-tickets",
        rust=(rust_test("baukit-suite", "platform_plan"),),
        ts=(
            ts("suite-client", "entitlements.test.ts"),
            ts("suite-client", "entitlements-canonical.test.ts"),
        ),
    ),
    WireFormat(
        "erasure receipt",
        "erasure",
        rust=(rust_unit("baukit-erasure", "model::tests", "model_tests.rs"),),
        ts=(ts("api-runtime", "erasure.test.ts"), ts("data-contracts", "erasure.test.ts")),
    ),
    WireFormat(
        "etag precondition",
        "etag-preconditions",
        rust=(rust_unit("baukit-http", "precondition::tests", "precondition/tests.rs"),),
    ),
    WireFormat(
        "export CSV",
        "export-csv",
        rust=(rust_unit("baukit-core", "export::tests", "export.rs"),),
        ts=(ts("data-contracts", "export.test.ts"),),
    ),
    WireFormat(
        "HLC",
        "hlc",
        rust=(rust_unit("baukit-sync", "hlc::tests", "hlc.rs"),),
        ts=(ts("sync-client", "hlc.test.ts"),),
    ),
    WireFormat(
        "import envelope", "import-envelope", ts=(ts("data-contracts", "import-envelope.test.ts"),)
    ),
    WireFormat(
        "limits",
        "limits",
        rust=(rust_unit("baukit-core", "limits::tests", "limits.rs"),),
        ts=(ts("data-contracts", "limits.test.ts"), ts("data-contracts", "limits-policy.test.ts")),
    ),
    WireFormat(
        "media grant",
        "media-grants",
        rust=(
            rust_unit("baukit-core", "media_grant::tests", "media_grant.rs"),
            rust_test("baukit-core", "media_grant_properties"),
        ),
    ),
    WireFormat(
        "notification plan", "notifications", ts=(ts("notifications-core", "plan-vectors.test.ts"),)
    ),
    WireFormat(
        "plan catalog",
        "plans",
        rust=(rust_test("baukit-suite", "platform_plan"),),
        ts=(ts("suite-client", "plan-catalog.test.ts"),),
    ),
    WireFormat(
        "platform API",
        "platform-api",
        rust=(rust_test("baukit-suite", "platform_hub"),),
    ),
    WireFormat(
        "platform event",
        "platform-events",
        rust=(
            rust_test("baukit-suite", "platform_hub"),
            rust_test("baukit-suite", "platform_signatures"),
            rust_test("baukit-suite", "platform_custom_inbox"),
        ),
    ),
    WireFormat(
        "product experience",
        "product-experience",
        rust=(rust_unit("baukit-test", "fixture_tests", "fixture_tests.rs"),),
        ts=(ts("preferences-core", "wire.test.ts"), ts("localization-core", "index.test.ts")),
    ),
    WireFormat(
        "resilience policy",
        "resilience",
        rust=(rust_test("baukit-resilience", "vectors"),),
        ts=(
            ts("api-runtime", "resilience-vectors.test.ts"),
            ts("sync-client", "scheduler-vectors.test.ts"),
        ),
    ),
    WireFormat(
        "trace",
        "trace",
        rust=(rust_test("baukit-trace", "vectors"),),
        ts=(ts("trace-validation", "encode.test.ts"),),
    ),
    WireFormat(
        "webhook signature",
        "webhooks",
        rust=(rust_test("baukit-core", "webhook_signature_vectors"),),
    ),
    WireFormat(
        "zoned time",
        "zoned-time",
        ts=(
            ts("localization-core", "zoned-time.test.ts"),
            ts("notifications-core", "zoned-vectors.test.ts"),
        ),
    ),
)


@dataclass
class CheckResult:
    side: str
    label: str
    passed: bool
    detail: str = ""


@dataclass
class FormatResult:
    wire_format: WireFormat
    checks: list[CheckResult] = field(default_factory=list)
    announced: bool = False

    @property
    def broken(self) -> bool:
        return any(not check.passed for check in self.checks)


def version_key(tag: str) -> tuple[int, int, int] | None:
    match = TAG_PATTERN.match(tag)
    if match is None:
        return None
    major, minor, patch = (int(part) for part in match.groups())
    return (major, minor, patch)


def newest_release(tags: list[str]) -> str | None:
    releases = [tag for tag in tags if version_key(tag) is not None]
    return max(releases, key=lambda tag: version_key(tag) or (0, 0, 0), default=None)


def git(*args: str, cwd: Path = ROOT, env: dict[str, str] | None = None) -> str:
    return run_process(
        ["git", *args], cwd=cwd, env=env, check=True, capture_output=True, text=True
    ).stdout


def release_below_head(root: Path = ROOT) -> str | None:
    head = git("rev-parse", "HEAD", cwd=root).strip()
    tags = git("tag", "--merged", "HEAD", "--list", "v*", cwd=root).split()
    return newest_release(
        [tag for tag in tags if git("rev-list", "-n", "1", tag, cwd=root).strip() != head]
    )


def previous_tag() -> str:
    tag = release_below_head()
    if tag is None:
        raise SystemExit("release-diff: no v* release tag below HEAD")
    return tag


def snapshot_commit(root: Path = ROOT) -> str:
    """The commit of the tracked files as they are now.

    `git stash create` exits with 1 when only the times of files changed. A refreshed copy of the
    index prevents that, and needs no lock on the index that other steps read at the same time.
    """
    with tempfile.TemporaryDirectory() as directory:
        index = Path(directory) / "index"
        shutil.copyfile(root / git("rev-parse", "--git-path", "index", cwd=root).strip(), index)
        env = {**os.environ, "GIT_INDEX_FILE": str(index)}
        run_process(["git", "update-index", "-q", "--refresh"], cwd=root, env=env, check=False)
        stash = git("stash", "create", cwd=root, env=env).strip()
    return stash or git("rev-parse", "HEAD", cwd=root).strip()


def add_worktree(path: Path, commit: str) -> None:
    git("worktree", "add", "--detach", "--force", str(path), commit)


def remove_worktree(path: Path) -> None:
    if path.exists():
        run_process(["git", "worktree", "remove", "--force", str(path)], cwd=ROOT, check=False)
    git("worktree", "prune")


def family_changed(previous: str, current: str, family: str) -> bool:
    result = run_process(
        ["git", "diff", "--quiet", previous, current, "--", f"fixtures/{family}"],
        cwd=ROOT,
        check=False,
    )
    return result.returncode != 0


def swap_fixtures(first: Path, second: Path, scratch: Path) -> None:
    shutil.rmtree(scratch, ignore_errors=True)
    shutil.move(first / "fixtures", scratch)
    shutil.move(second / "fixtures", first / "fixtures")
    shutil.move(scratch, second / "fixtures")


def passed_count(output: str, pattern: re.Pattern[str]) -> int:
    return sum(int(count) for count in pattern.findall(output))


def run_logged(command: list[str], cwd: Path, log: Path, env: dict[str, str]) -> tuple[int, str]:
    result = run_process(command, cwd=cwd, env=env, capture_output=True, text=True, check=False)
    output = result.stdout + result.stderr
    with log.open("a", encoding="utf-8") as handle:
        handle.write(f"$ {' '.join(command)}\n{output}\n")
    return result.returncode, output


def outcome(side: str, label: str, code: int, count: int) -> CheckResult:
    if code != 0:
        return CheckResult(side, label, False, f"exit {code}")
    if count == 0:
        return CheckResult(side, label, False, "ran no tests")
    return CheckResult(side, label, True, f"{count} passed")


@dataclass
class Side:
    name: str
    tree: Path
    target: Path
    log: Path
    env: dict[str, str]
    typescript_installed: bool = False
    typescript_built: set[str] = field(default_factory=set)

    def has(self, relative: str) -> bool:
        return (self.tree / relative).is_file()

    def rust_args(self, check: RustCheck) -> tuple[str, ...]:
        match check.args:
            case ("--test", target):
                manifest = self.tree / "rust/crates" / check.crate / "Cargo.toml"
                integration = self.tree / "rust/crates" / check.crate / "tests/integration.rs"
                if manifest.is_file() and integration.is_file():
                    data = tomllib.loads(manifest.read_text(encoding="utf-8"))
                    autotests = data.get("package", {}).get("autotests", True)
                    explicit = {entry.get("name") for entry in data.get("test", ())}
                    if target != "integration" and not autotests and target not in explicit:
                        return ("--test", "integration", "--", f"{target}::")
        return check.args

    def run_rust(self, check: RustCheck) -> CheckResult:
        args = self.rust_args(check)
        label = f"cargo test -p {check.crate} {' '.join(args)}"
        if not self.has(check.source):
            return CheckResult(self.name, label, True, "no decoder on this side")
        command = [
            "cargo",
            "test",
            "--manifest-path",
            str(self.tree / "rust/Cargo.toml"),
            "-p",
            check.crate,
        ]
        command += ["--target-dir", str(self.target), *args]
        code, output = run_logged(command, self.tree, self.log, self.env)
        return outcome(self.name, label, code, passed_count(output, CARGO_RESULT))

    def prepare_typescript(self, package: str) -> None:
        typescript = str(self.tree / "typescript")
        commands = []
        if not self.typescript_installed:
            commands.append(
                ["corepack", "pnpm", "--dir", typescript, "install", "--frozen-lockfile"]
            )
        if package not in self.typescript_built:
            build = ["corepack", "pnpm", "--dir", typescript, "exec", "turbo", "run", "build"]
            commands.append([*build, f"--filter=@baukit/{package}...", "--concurrency=2"])
        for command in commands:
            code, _ = run_logged(command, self.tree, self.log, self.env)
            if code != 0:
                shown = " ".join(command)
                raise SystemExit(
                    f"release-diff: `{shown}` failed on the {self.name} side, see {self.log}"
                )
        self.typescript_installed = True
        self.typescript_built.add(package)

    def run_ts(self, check: TsCheck) -> CheckResult:
        package = self.tree / "typescript/packages" / check.package
        label = f"vitest {check.package}/{check.test_file}"
        if not (package / check.test_file).is_file():
            return CheckResult(self.name, label, True, "no decoder on this side")
        self.prepare_typescript(check.package)
        command = [
            "corepack",
            "pnpm",
            "exec",
            "vitest",
            "run",
            "--config",
            "../../vitest.config.ts",
            check.test_file,
        ]
        code, output = run_logged(command, package, self.log, self.env)
        return outcome(self.name, label, code, passed_count(output, VITEST_RESULT))


def added_breaking_lines(previous_text: str, current_text: str) -> list[str]:
    known = set(previous_text.splitlines())
    return [
        line
        for line in current_text.splitlines()
        if BREAKING_LINE.match(line) and line not in known
    ]


def announces(wire_format: WireFormat, lines: list[str]) -> bool:
    names = [name.lower() for name in wire_format.names()]
    return any(name in line.lower() for line in lines for name in names)


def read_at(commit: str, relative: str) -> str:
    result = run_process(
        ["git", "show", f"{commit}:{relative}"],
        check=False,
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    return result.stdout if result.returncode == 0 else ""


def is_announced(wire_format: WireFormat, previous: str, current_tree: Path) -> bool:
    for changelog in wire_format.owner_changelogs():
        path = current_tree / changelog
        current_text = path.read_text(encoding="utf-8") if path.is_file() else ""
        if announces(wire_format, added_breaking_lines(read_at(previous, changelog), current_text)):
            return True
    return False


def file_digests(tree: Path, side: str) -> dict[str, str]:
    """Digest every file, with the side's checkout path masked so that only content differs."""
    checkout_path = re.compile(rf"/{side}/(rust|typescript)\b".encode())
    digests = {}
    for path in sorted(tree.rglob("*")):
        if path.is_file() and not path.is_symlink():
            digests[path.relative_to(tree).as_posix()] = hashlib.sha256(
                checkout_path.sub(rb"/checkout/\1", path.read_bytes())
            ).hexdigest()
    return digests


def tree_changes(previous: dict[str, str], current: dict[str, str]) -> dict[str, list[str]]:
    return {
        "Added": sorted(current.keys() - previous.keys()),
        "Removed": sorted(previous.keys() - current.keys()),
        "Changed": sorted(
            path for path in previous.keys() & current.keys() if previous[path] != current[path]
        ),
    }


def render_fixture(side: Side, output: Path) -> Path:
    cli_target = side.target.parent / f"cli-{side.name}"
    build = [
        "cargo",
        "build",
        "--manifest-path",
        str(side.tree / "cli/Cargo.toml"),
        "--bin",
        "baukit",
    ]
    code, _ = run_logged([*build, "--target-dir", str(cli_target)], side.tree, side.log, side.env)
    if code != 0:
        raise SystemExit(f"release-diff: the {side.name} CLI failed to build, see {side.log}")
    shutil.rmtree(output, ignore_errors=True)
    output.mkdir(parents=True)
    render = [
        str(cli_target / "debug/baukit"),
        "new",
        FIXTURE_NAME,
        *RENDER_FLAGS,
        "--dir",
        str(output),
        "--baukit-path",
        str(side.tree / "rust"),
    ]
    code, _ = run_logged(render, side.tree, side.log, side.env)
    if code != 0:
        raise SystemExit(
            f"release-diff: the {side.name} CLI failed to render the fixture, see {side.log}"
        )
    return output / FIXTURE_NAME


def format_report(
    tag: str, results: list[FormatResult], skipped: list[str], changes: dict[str, list[str]] | None
) -> str:
    lines = [f"# Release diff against {tag}", "", "## Wire vectors", ""]
    for result in results:
        state = "ok"
        if result.broken:
            state = "break announced with Breaking:" if result.announced else "UNANNOUNCED BREAK"
        lines.append(
            f"- {result.wire_format.name} (`fixtures/{result.wire_format.family}`): {state}"
        )
        lines += [f"  - {check.side}: {check.label}: {check.detail}" for check in result.checks]
    if skipped:
        lines += ["", "Unchanged since the previous release: " + ", ".join(skipped) + "."]
    if changes is not None:
        lines += ["", "## Generated fixture tree", ""]
        for kind, paths in changes.items():
            lines.append(f"### {kind} ({len(paths)})")
            lines += [f"- `{path}`" for path in paths] or ["- none"]
            lines.append("")
    return "\n".join(lines).rstrip() + "\n"


def check_format(wire_format: WireFormat, sides: dict[str, Side]) -> FormatResult:
    result = FormatResult(wire_format)
    for side in sides.values():
        result.checks += [side.run_rust(check) for check in wire_format.rust]
        result.checks += [side.run_ts(check) for check in wire_format.ts]
    return result


def selected_formats(
    tag: str, snapshot: str, every_format: bool
) -> tuple[list[WireFormat], list[str]]:
    chosen, skipped = [], []
    for wire_format in FORMATS:
        if every_format or family_changed(tag, snapshot, wire_format.family):
            chosen.append(wire_format)
        else:
            skipped.append(wire_format.name)
    return chosen, skipped


def build_env() -> dict[str, str]:
    env = dict(os.environ)
    env.setdefault("CARGO_BUILD_JOBS", "4")
    env.setdefault("VITEST_MAX_WORKERS", "4")
    env.pop("BAUKIT_TEST_POSTGRES_SERVER_URL", None)
    return env


def run(args: argparse.Namespace) -> int:
    work = ROOT / WORK_DIR_NAME
    work.mkdir(exist_ok=True)
    tag = args.previous or previous_tag()
    snapshot = snapshot_commit()
    env = build_env()
    sides = {
        name: Side(name, work / name, work / "target" / name, work / f"{name}.log", env)
        for name in SIDES
    }
    try:
        for side in sides.values():
            remove_worktree(side.tree)
            side.log.write_text("", encoding="utf-8")
        add_worktree(sides["previous"].tree, tag)
        add_worktree(sides["current"].tree, snapshot)
        formats, skipped = selected_formats(tag, snapshot, args.every_format)
        changes = None
        if not args.skip_tree:
            trees = {
                name: render_fixture(side, work / "render" / name) for name, side in sides.items()
            }
            changes = tree_changes(
                file_digests(trees["previous"], "previous"),
                file_digests(trees["current"], "current"),
            )
        swap_fixtures(sides["previous"].tree, sides["current"].tree, work / "fixtures-swap")
        results = [check_format(wire_format, sides) for wire_format in formats]
        for result in results:
            result.announced = result.broken and is_announced(
                result.wire_format, tag, sides["current"].tree
            )
    finally:
        for side in sides.values():
            remove_worktree(side.tree)
    report = format_report(tag, results, skipped, changes)
    Path(args.report).write_text(report, encoding="utf-8")
    print(report)
    if results:
        note(f"checked {len(results)} wire formats")
    if skipped:
        note(f"skipped {len(skipped)} formats whose vectors did not change")
    if changes is not None:
        note("checked 1 generated fixture trees")
    unannounced = [
        result.wire_format.name for result in results if result.broken and not result.announced
    ]
    if unannounced:
        print(f"release-diff: unannounced wire breaks: {', '.join(unannounced)}", file=sys.stderr)
        return 1
    return 0


def print_previous() -> int:
    tag = previous_tag()
    print(tag, git("rev-list", "-n", "1", tag).strip())
    return 0


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--previous", help="release tag to compare with (default: newest v* tag below HEAD)"
    )
    parser.add_argument(
        "--report", default=str(ROOT / WORK_DIR_NAME / "report.md"), help="markdown report path"
    )
    parser.add_argument(
        "--every-format",
        action="store_true",
        help="also check formats whose vectors did not change",
    )
    parser.add_argument(
        "--skip-tree", action="store_true", help="skip part (b), the generated fixture tree diff"
    )
    parser.add_argument(
        "--print-previous",
        action="store_true",
        help="print the previous tag and its commit, then exit",
    )
    return parser.parse_args(argv)


if __name__ == "__main__":
    arguments = parse_args(sys.argv[1:])
    sys.exit(print_previous() if arguments.print_previous else run(arguments))
