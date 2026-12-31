#!/usr/bin/env python3
"""Check baukit's reference migrations against rust/migrations.toml.

order         every crate with migrations is listed once, after the crates it names
lint          no migration of the last release changed or went away, and squawk over every
              migration that is not in the shipped baseline
double-apply  apply all migrations in order on a fresh Postgres, then again: new files must
              rerun cleanly and leave the schema unchanged
add-new       add the migrations written since a release to the files in a checkout of that release
"""

from __future__ import annotations

import argparse
import os
import re
import secrets
import subprocess
import sys
import time
import tomllib
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass, field
from pathlib import Path

from process_runner import run_process
from release_diff import git, release_below_head
from step_count import note
from stop_signals import end_on_stop_signals, run_to_its_end

ROOT = Path(__file__).resolve().parents[1]
MIGRATIONS = ":(glob)rust/crates/*/migrations/*.sql"
MANIFEST = ROOT / "rust" / "migrations.toml"
NO_TRANSACTION = "-- no-transaction"
PG_VERSION = "18"
READY_ATTEMPTS = 60
READY_POLL_SECONDS = 1.0
RESTRICT_PREFIXES = ("\\restrict ", "\\unrestrict ")
CONCURRENTLY = re.compile(r"\bCONCURRENTLY\s+", re.IGNORECASE)
CONTAINER_LABEL = "baukit.check-migrations=1"
DOCKER_RETRY = ("bash", str(Path(__file__).resolve().with_name("docker-retry.sh")))


@dataclass(frozen=True)
class Plan:
    crates: list[dict]
    shipped: frozenset[str]
    image: str
    test_setups: list[dict] = field(default_factory=list)

    def files(self) -> list[Path]:
        ordered = []
        for crate in self.crates:
            ordered.extend(
                sorted((ROOT / "rust" / "crates" / crate["name"] / "migrations").glob("*.sql"))
            )
        return ordered

    def is_shipped(self, path: Path) -> bool:
        return path.relative_to(ROOT).as_posix() in self.shipped


def load_plan(manifest: Path = MANIFEST) -> Plan:
    data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    return Plan(
        data["crate"],
        frozenset(data["shipped"]["files"]),
        data["postgres_image"],
        data.get("old_binary", {}).get("test_setup", []),
    )


def order_errors(plan: Plan, crates_dir: Path) -> list[str]:
    names = [crate["name"] for crate in plan.crates]
    errors = [f"{name} is listed twice" for name in set(names) if names.count(name) > 1]
    on_disk = {path.parent.parent.name for path in crates_dir.glob("*/migrations/*.sql")}
    errors += [f"{name} has migrations but is not listed" for name in sorted(on_disk - set(names))]
    errors += [f"{name} is listed but has no migrations" for name in sorted(set(names) - on_disk)]
    for index, crate in enumerate(plan.crates):
        for parent in crate.get("after", []):
            if parent not in names[:index]:
                errors.append(f"{crate['name']} must come after {parent}")
        errors += [
            f"{crate['name']} names a missing separate file: {name}"
            for name in crate.get("separate", [])
            if not (crates_dir / crate["name"] / "migrations" / name).is_file()
        ]
    missing = [file for file in sorted(plan.shipped) if not (ROOT / file).is_file()]
    errors += [f"shipped baseline names a missing file: {file}" for file in missing]
    return errors


def released_file_errors(root: Path = ROOT) -> list[str]:
    tag = release_below_head(root)
    if tag is None:
        return [
            "found no v* release tag below HEAD to compare the shipped migrations with; "
            "run `git fetch --tags`, with `--unshallow` in a shallow clone, "
            "or `fetch-depth: 0` in a workflow checkout"
        ]
    changed = git(
        "diff",
        "--no-renames",
        "--diff-filter=a",
        "--name-only",
        "-z",
        tag,
        "--",
        MIGRATIONS,
        cwd=root,
    )
    return [
        f"{file} differs from {tag} or is gone; sqlx refuses to migrate a database that applied "
        "the released file, so restore it and add a new migration"
        for file in changed.split("\0")
        if file
    ]


def lint(plan: Plan) -> int:
    errors = released_file_errors()
    if errors:
        print("\n".join(f"ERROR: {error}" for error in errors), file=sys.stderr)
        return 1
    new_files = [str(path.relative_to(ROOT)) for path in plan.files() if not plan.is_shipped(path)]
    if not new_files:
        print("check-migrations: no migrations newer than the shipped baseline")
        return 0
    outside = [file for file in new_files if runs_outside_transaction(ROOT / file)]
    in_transaction = [file for file in new_files if file not in outside]
    status = 0
    for files, flags in ((in_transaction, ["--assume-in-transaction"]), (outside, [])):
        if files:
            status |= squawk(files, flags)
    return status


def runs_outside_transaction(path: Path) -> bool:
    return path.read_text().lstrip().startswith(NO_TRANSACTION)


def squawk(files: list[str], flags: list[str]) -> int:
    command = ["squawk", f"--pg-version={PG_VERSION}", *flags, *files]
    return run_process(command, cwd=ROOT).returncode


def docker(*args: str, stdin: str | None = None) -> subprocess.CompletedProcess[str]:
    return run_process(["docker", *args], input=stdin, capture_output=True, text=True)


@contextmanager
def postgres(image: str) -> Iterator[str]:
    container = f"baukit-check-migrations-{os.getpid()}-{secrets.token_hex(4)}"
    try:
        command = [
            *DOCKER_RETRY,
            "docker",
            "run",
            "-d",
            "--rm",
            "--name",
            container,
            "--label",
            CONTAINER_LABEL,
            "-e",
            "POSTGRES_HOST_AUTH_METHOD=trust",
            "-p",
            "127.0.0.1::5432",
            image,
        ]
        started = run_process(command, capture_output=True, text=True)
        if started.returncode != 0:
            raise SystemExit(f"check-migrations: docker run failed: {started.stderr}")
        for _ in range(READY_ATTEMPTS):
            if (
                docker(
                    "exec", container, "pg_isready", "-U", "postgres", "-h", "127.0.0.1"
                ).returncode
                == 0
            ):
                break
            time.sleep(READY_POLL_SECONDS)
        else:
            raise SystemExit("check-migrations: postgres did not become ready")
        yield container
    finally:
        run_to_its_end(["docker", "rm", "--force", "--volumes", container], capture_output=True)


def psql_input(sql: str) -> tuple[list[str], str | None]:
    """sqlx sends a no-transaction file as one simple query, which PostgreSQL runs as one
    implicit transaction block. `psql -c` does the same; `psql -f` would split it into
    statements and hide a CONCURRENTLY that fails next to another statement."""
    if sql.lstrip().startswith(NO_TRANSACTION):
        return ["-c", sql], None
    return ["--single-transaction", "-f", "-"], sql


def apply(container: str, path: Path) -> subprocess.CompletedProcess[str]:
    args, stdin = psql_input(path.read_text(encoding="utf-8"))
    return docker(
        "exec",
        "-i",
        container,
        "psql",
        "-U",
        "postgres",
        "-q",
        "-v",
        "ON_ERROR_STOP=1",
        *args,
        stdin=stdin,
    )


def normalized_schema(dump: str) -> str:
    """pg_dump 17.6 and later wrap the dump in `\\restrict <random key>` lines."""
    return "\n".join(line for line in dump.splitlines() if not line.startswith(RESTRICT_PREFIXES))


def schema(container: str) -> str:
    dump = docker("exec", container, "pg_dump", "-U", "postgres", "--schema-only").stdout
    return normalized_schema(dump)


def apply_all(container: str, files: list[Path]) -> list[str]:
    errors = []
    for path in files:
        result = apply(container, path)
        if result.returncode != 0:
            errors.append(f"{path.relative_to(ROOT)} failed on a fresh database:\n{result.stderr}")
    return errors


def rerun_files(plan: Plan) -> list[Path]:
    """Files the second pass applies. Shipped files are skipped: their reruns may fail or
    duplicate objects, and that would mask what a new file does on its second run."""
    return [path for path in plan.files() if not plan.is_shipped(path)]


def double_apply(plan: Plan) -> int:
    files = plan.files()
    reruns = rerun_files(plan)
    with postgres(plan.image) as container:
        errors = apply_all(container, files)
        before = schema(container)
        for path in reruns:
            result = apply(container, path)
            if result.returncode != 0:
                errors.append(f"{path.relative_to(ROOT)} is not re-runnable:\n{result.stderr}")
        if schema(container) != before:
            errors.append("the second run changed the schema")
    for error in errors:
        print(f"ERROR: {error}", file=sys.stderr)
    note(f"checked {len(files)} migrations")
    print(f"check-migrations: applied {len(files)} migrations, reran {len(reruns)} new ones")
    return 1 if errors else 0


def adapt_tests(setups: list[dict], release: Path, tag: str) -> None:
    """Replaces text in the release's checkout as its `[[old_binary.test_setup]]` entries say."""
    for setup in setups:
        if setup["release"] != tag:
            continue
        path = release / setup["file"]
        source = path.read_text(encoding="utf-8")
        if setup["old"] not in source:
            sys.exit(f"ERROR: old_binary.test_setup: {setup['file']} of {tag} lacks {setup['old']}")
        path.write_text(source.replace(setup["old"], setup["new"]), encoding="utf-8")


def new_parents(crate: dict, released: list[dict]) -> list[str]:
    """The crates that `after` names now and did not name in the release. The release's tests of
    this crate apply no migration of theirs."""
    before = next((other for other in released if other["name"] == crate["name"]), {})
    return [name for name in crate.get("after", []) if name not in before.get("after", [])]


def add_new(plan: Plan, release: Path, root: Path = ROOT) -> list[str]:
    """Adds each crate's new migrations to the end of its last released file that is not
    `separate`, behind the migrations of every crate that `after` names since the release. Every
    test that builds the released schema applies that file, from the file or from the crate's
    constant. A crate that the release does not have is left out."""
    added = []
    released_crates = load_plan(release / "rust" / "migrations.toml").crates
    for crate in plan.crates:
        migrations = Path("rust", "crates", crate["name"], "migrations")
        released = sorted((release / migrations).glob("*.sql"))
        names = {path.name for path in released}
        new = [path for path in sorted((root / migrations).glob("*.sql")) if path.name not in names]
        if not released or not new:
            continue
        separate = crate.get("separate", [])
        base = [path for path in released if path.name not in separate][-1]
        parents = [
            path
            for parent in new_parents(crate, released_crates)
            for path in sorted((root / "rust" / "crates" / parent / "migrations").glob("*.sql"))
        ]
        base.write_text(one_script([base, *parents, *new]), encoding="utf-8")
        added += [path.relative_to(root).as_posix() for path in new]
    return added


def one_script(files: list[Path]) -> str:
    """sqlx sends the script as one implicit transaction, which refuses CONCURRENTLY. Without the
    word the schema is the same."""
    script = "\n;\n".join(path.read_text(encoding="utf-8") for path in files)
    return CONCURRENTLY.sub("", script)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("command", choices=["order", "lint", "double-apply", "add-new"])
    parser.add_argument("--release", type=Path, help="checkout of the release for add-new")
    parser.add_argument("--tag", help="tag of the release for add-new")
    args = parser.parse_args(argv)
    for option in (args.release, args.tag):
        if (args.command == "add-new") != (option is not None):
            parser.error("add-new needs --release and --tag, and no other command takes them")
    end_on_stop_signals()
    plan = load_plan()
    errors = order_errors(plan, ROOT / "rust" / "crates")
    if errors:
        print("\n".join(f"ERROR: {error}" for error in errors), file=sys.stderr)
        return 1
    if args.release is not None:
        adapt_tests(plan.test_setups, args.release, args.tag)
        print("\n".join(add_new(plan, args.release)))
        return 0
    commands = {"order": lambda _: 0, "lint": lint, "double-apply": double_apply}
    return commands[args.command](plan)


if __name__ == "__main__":
    sys.exit(main())
