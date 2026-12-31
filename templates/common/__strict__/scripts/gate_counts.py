#!/usr/bin/env python3
"""Count what a gate step checked, so a step that checks nothing cannot pass unseen.

A step appends records to the file in BAUKIT_GATE_COUNTS, one per line:

    checked NUMBER WHAT     the tool worked on NUMBER of WHAT; 0 fails the step
    skipped NUMBER REASON   NUMBER of them were left out
    shard RAN of TOTAL WHAT this shard of BAUKIT_GATE_SHARD ran RAN of the step's TOTAL
    empty REASON            the run or the manifest gives the step nothing to do
    uncounted REASON        the tool reports no number
    untested REASON         the step could not do its check; the gate says so and stores no pass
    partial REASON          the step checked part of its work and left the rest; the gate says so
    covered NUMBER TESTS    NUMBER of its tests did the work of a later step in this gate run
    covered-by STEP         STEP did this step's work in this gate run

Scripts write these lines themselves. `gate_counts.py` writes them from a tool's report:
`files WHAT PATTERN...`, `lines WHAT`, `cargo-targets MANIFEST`, `junit FILE...`, `jest FILE`,
`junit-of WHAT FILE...`, which counts the tests as WHAT,
`playwright FILE`, `playwright-shard LIST FILE`, `turbo DIRECTORY`, and
`cargo-tests MANIFEST [ARGUMENT...]`, which lists the tests those `cargo test` arguments select.
`playwright-covered FILE PROJECTS SPEC...` writes a `covered` record for each spec file, relative to
web/, on each of the comma-separated projects. `find-covered COUNTS REPEATS PROJECTS SPEC...` reads
them from the counts file of another step and prints how many tests they name. It exits with 1
unless this gate run, by BAUKIT_GATE_RUN_ID, ran every spec REPEATS times on every project.
Two commands also run the tests they count:
`tests FILE...` for unittest files and `discover DIRECTORY PATTERN` for `unittest discover`.
`--or-empty REASON` before a command writes an `empty` record when the tool found nothing, for a
run that only looks at what a change touches.

`finish STEP SETTINGS` prints the step's `checked N, skipped M` line. It fails when the step wrote
no record, and when a record counts zero, unless `[quality.allow_empty]` in SETTINGS gives a
reason for STEP.
"""

from __future__ import annotations

import importlib.util
import json
import os
import sys
import tempfile
import tomllib
import unittest
from collections import Counter
from collections.abc import Callable, Iterator, Mapping
from dataclasses import asdict, dataclass
from fnmatch import fnmatchcase
from pathlib import Path
from xml.parsers import expat

from process_runner import run_process

COUNTS_VARIABLE = "BAUKIT_GATE_COUNTS"
COUNTS_DIRECTORY = "counts"
RUN_ID_VARIABLE = "BAUKIT_GATE_RUN_ID"
SHARD = "shard"
COVERED = "covered"
KINDS_WITH_NUMBER = ("checked", "skipped", SHARD, COVERED)
COVERED_BY = "covered-by"
KINDS = (*KINDS_WITH_NUMBER, COVERED_BY, "empty", "uncounted", "untested", "partial")
USAGE_EXIT = 2
SKIPPED_TESTS = "skipped by the test run"
UNTRACKED_DIRECTORIES = {".git", "node_modules", "target", ".quality-gate"}


class CountError(Exception):
    """A record or a report that cannot be read."""


@dataclass(frozen=True)
class Record:
    kind: str
    number: int
    text: str

    def line(self) -> str:
        number = f" {self.number}" if self.kind in KINDS_WITH_NUMBER else ""
        return f"{self.kind}{number} {self.text}"


@dataclass(frozen=True)
class StepCounts:
    checked: int
    skipped: int
    detail: str
    uncounted: str | None = None
    covered: int = 0
    covered_by: str | None = None
    untested: str | None = None
    partial: str | None = None

    def describe(self) -> str:
        if self.untested is not None:
            return f"not tested: {self.untested}"
        if self.uncounted is not None and self.checked == 0:
            return f"not counted: {self.uncounted}"
        detail = f" ({self.detail})" if self.detail else ""
        return f"checked {self.checked}, skipped {self.skipped}{detail}"


def parse_record(line: str) -> Record:
    kind, _, rest = line.strip().partition(" ")
    if kind not in KINDS:
        raise CountError(f"unknown record '{line}'; a record starts with {', '.join(KINDS)}")
    number = 0
    if kind in KINDS_WITH_NUMBER:
        digits, _, rest = rest.strip().partition(" ")
        if not (digits.isascii() and digits.isdigit()):
            raise CountError(f"record '{line}' needs a number after {kind}")
        number = int(digits)
    if not rest.strip():
        raise CountError(f"record '{line}' does not say what or why")
    return Record(kind, number, rest.strip())


def read_records(path: Path) -> list[Record]:
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except FileNotFoundError:
        return []
    return [parse_record(line) for line in lines if line.strip()]


def merged(records: list[Record], kind: str) -> dict[str, int]:
    totals: dict[str, int] = {}
    for record in records:
        if record.kind == kind:
            totals[record.text] = totals.get(record.text, 0) + record.number
    return totals


def summarize(records: list[Record], allowed: str | None = None) -> StepCounts:
    checked, skipped = merged(records, "checked"), merged(records, "skipped")
    empty, uncounted = merged(records, "empty"), merged(records, "uncounted")
    parts = [f"{number} {what}" for what, number in checked.items() if number]
    parts += [f"{number} {reason}" for reason, number in skipped.items() if number]
    parts += [f"shard with {number} {text}" for text, number in merged(records, SHARD).items()]
    parts += empty
    if allowed is not None and sum(checked.values()) == 0:
        parts.append(allowed)
    if checked:
        parts += [f"not counted: {reason}" for reason in uncounted]
    return StepCounts(
        sum(checked.values()),
        sum(skipped.values()),
        "; ".join(parts),
        "; ".join(uncounted) if uncounted else None,
        sum(merged(records, COVERED).values()),
        next(iter(merged(records, COVERED_BY)), None),
        "; ".join(merged(records, "untested")) or None,
        "; ".join(merged(records, "partial")) or None,
    )


def verdict(step: str, records: list[Record], allowed: str | None, settings: str) -> str | None:
    """Why the step fails, or None. `gate_remote.py` judges the shards of a step together."""
    if not records:
        return (
            f"gate: {step} reported no count; write 'checked NUMBER WHAT' or 'uncounted REASON' "
            f"to ${COUNTS_VARIABLE}, or call count in the step"
        )
    if merged(records, "untested"):
        return None
    checked = merged(records, "checked")
    zero = [what for what, number in checked.items() if number == 0]
    if any(record.kind == SHARD for record in records):
        return None
    only_skipped = all(record.kind in ("skipped", COVERED, COVERED_BY) for record in records)
    if allowed is None and (zero or only_skipped):
        return (
            f"gate: {step} checked {', '.join(f'0 {what}' for what in zero) or 'nothing'}. "
            f"If that is right, say why in {settings}:\n"
            f'[quality.allow_empty]\n{step} = "REASON"'
        )
    return None


def allow_empty(settings: Mapping) -> dict[str, str]:
    return dict(settings.get("quality", {}).get("allow_empty", {}))


def allow_empty_error(settings: Mapping, step_names: list[str]) -> str | None:
    table = settings.get("quality", {}).get("allow_empty", {})
    if not isinstance(table, dict):
        return "gate: quality.allow_empty must be a table of step names to reasons"
    unknown = sorted(set(table) - set(step_names))
    if unknown:
        return f"gate: quality.allow_empty names unknown steps: {', '.join(unknown)}"
    blank = sorted(
        name for name, why in table.items() if not isinstance(why, str) or not why.strip()
    )
    if blank:
        return f"gate: quality.allow_empty gives no reason for: {', '.join(blank)}"
    return None


def read_counts(log_directory: Path, step: str) -> StepCounts | None:
    """The result `finish` left for a step, or None."""
    path = log_directory / COUNTS_DIRECTORY / f"{step}.json"
    try:
        return StepCounts(**json.loads(path.read_text(encoding="utf-8")))
    except (OSError, ValueError, TypeError):
        return None


def uncounted_steps(counts: Mapping[str, StepCounts | None]) -> list[str]:
    return [
        f"{step} ({found.uncounted})"
        for step, found in counts.items()
        if found is not None and found.uncounted is not None
    ]


def untested_steps(counts: Mapping[str, StepCounts | None]) -> list[str]:
    return [
        f"{step} ({found.untested})"
        for step, found in counts.items()
        if found is not None and found.untested is not None
    ]


def partial_steps(counts: Mapping[str, StepCounts | None]) -> list[str]:
    return [
        f"{step} ({found.partial})"
        for step, found in counts.items()
        if found is not None and found.untested is None and found.partial is not None
    ]


def counts_file() -> Path:
    value = os.environ.get(COUNTS_VARIABLE)
    if not value:
        raise CountError(f"{COUNTS_VARIABLE} is not set")
    return Path(value)


def add(*records: Record) -> None:
    with counts_file().open("a", encoding="utf-8") as output:
        output.writelines(f"{parse_record(record.line()).line()}\n" for record in records)


def finish(step: str, settings_path: str) -> int:
    path = counts_file()
    records = read_records(path)
    allowed = allow_empty(tomllib.loads(Path(settings_path).read_text(encoding="utf-8"))).get(step)
    problem = verdict(step, records, allowed, settings_path)
    if problem is not None:
        print(problem, file=sys.stderr)
        return 1
    counts = summarize(records, allowed)
    path.with_name(f"{step}.json").write_text(json.dumps(asdict(counts)) + "\n", encoding="utf-8")
    print(f"gate: {step} {counts.describe()}")
    return 0


def in_git_repository() -> bool:
    found = run_process(["git", "rev-parse", "--show-toplevel"], capture_output=True, text=True)
    return found.returncode == 0 and Path(found.stdout.strip()) == Path.cwd().resolve()


def walked_files(patterns: list[str]) -> list[str]:
    """The files below the working directory, for a product that is not in git yet."""
    excluded = [pattern[2:] for pattern in patterns if pattern.startswith(":!")]
    wanted = [pattern for pattern in patterns if not pattern.startswith(":!")]
    paths = []
    for directory, names, files in os.walk("."):
        names[:] = [name for name in names if name not in UNTRACKED_DIRECTORIES]
        paths += [(Path(directory) / file).as_posix() for file in files]
    return sorted(
        path
        for path in paths
        if any(fnmatchcase(path, pattern) for pattern in wanted)
        and not any(fnmatchcase(path, pattern) for pattern in excluded)
    )


def repository_files(patterns: list[str]) -> list[str]:
    """Files that match git pathspecs, tracked or not, without the ignored ones."""
    if not in_git_repository():
        return walked_files(patterns)
    listing = run_process(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", *patterns],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    return sorted({path for path in listing.split("\0") if path and Path(path).is_file()})


def cargo_targets(manifest: str) -> int:
    metadata = json.loads(
        run_process(
            [
                "cargo",
                "metadata",
                "--format-version",
                "1",
                "--no-deps",
                "--manifest-path",
                manifest,
            ],
            capture_output=True,
            text=True,
            check=True,
        ).stdout
    )
    return sum(len(package["targets"]) for package in metadata["packages"])


def cargo_tests(manifest: str, arguments: list[str]) -> int:
    listing = run_process(
        [
            "cargo",
            "test",
            "--manifest-path",
            manifest,
            *arguments,
            "--",
            "--list",
            "--format",
            "terse",
        ],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    return sum(line.endswith(": test") for line in listing.splitlines())


def tests_and_skips(total: int, skipped: int, what: str = "tests") -> list[Record]:
    records = [Record("checked", total - skipped, what)]
    return [*records, Record("skipped", skipped, SKIPPED_TESTS)] if skipped else records


def junit_elements(path: str) -> Counter[str]:
    """How often each element occurs. A report that declares entities is refused."""
    elements: Counter[str] = Counter()

    def refuse(*_: object) -> None:
        raise CountError(f"{path} has a document type declaration")

    parser = expat.ParserCreate()
    parser.StartDoctypeDeclHandler = refuse
    parser.StartElementHandler = lambda name, _: elements.update([name])
    with open(path, "rb") as report:
        parser.ParseFile(report)
    return elements


def junit_records(paths: list[str], what: str = "tests") -> list[Record]:
    elements = sum(map(junit_elements, paths), Counter())
    return tests_and_skips(elements["testcase"], elements["skipped"], what)


def jest_records(path: str) -> list[Record]:
    report = json.loads(Path(path).read_text(encoding="utf-8"))
    skipped = report["numPendingTests"] + report["numTodoTests"]
    return tests_and_skips(report["numTotalTests"], skipped)


def playwright_records(path: str) -> list[Record]:
    stats = json.loads(Path(path).read_text(encoding="utf-8"))["stats"]
    ran = stats["expected"] + stats["unexpected"] + stats["flaky"]
    return tests_and_skips(ran + stats["skipped"], stats["skipped"])


def playwright_shard_records(listing: str, report: str) -> list[Record]:
    """How many of the tests that `playwright test --list` names the shard of REPORT ran."""
    total, ran = (
        sum(record.number for record in playwright_records(path)) for path in (listing, report)
    )
    return [Record(SHARD, ran, f"of {total} tests")]


def covered_text(run: str, spec: str, project: str, repeats: int) -> str:
    return f"{spec} on {project}, {repeats} runs each, in gate run {run}"


def suite_specs(suites: list[dict]) -> Iterator[dict]:
    for suite in suites:
        yield from suite.get("specs", [])
        yield from suite_specs(suite.get("suites", []))


def playwright_covered_records(path: str, projects: str, *specs: str) -> list[Record]:
    """How many tests of each spec file ran on each project. None outside a gate run, and none when
    every one of them was skipped."""
    run = os.environ.get(RUN_ID_VARIABLE)
    if not run:
        return []
    report = json.loads(Path(path).read_text(encoding="utf-8"))
    root = Path(report["config"]["rootDir"])
    repeats = {entry["name"]: entry["repeatEach"] for entry in report["config"]["projects"]}
    names = {Path("web", spec).resolve(): spec for spec in specs}
    found: Counter[str] = Counter()
    ran = False
    for spec in suite_specs(report["suites"]):
        name = names.get((root / spec["file"]).resolve())
        for test in spec["tests"]:
            project = test["projectName"]
            if name is not None and project in projects.split(","):
                found[covered_text(run, name, project, repeats[project])] += 1
                ran = ran or test["status"] != "skipped"
    return [Record(COVERED, number, text) for text, number in found.items()] if ran else []


def covered_tests(path: str, repeats: str, projects: str, *specs: str) -> int:
    """The number of tests that did this step's work in this gate run, or 0 when one is missing."""
    run = os.environ.get(RUN_ID_VARIABLE)
    if not run:
        return 0
    covered = merged(read_records(Path(path)), COVERED)
    wanted = [
        covered.get(covered_text(run, spec, project, int(repeats)), 0)
        for spec in specs
        for project in projects.split(",")
    ]
    return sum(wanted) if all(wanted) else 0


def turbo_records(directory: str) -> list[Record]:
    """The newest run summary that `turbo run --summarize` left under DIRECTORY."""
    summaries = list((Path(directory) / ".turbo" / "runs").glob("*.json"))
    if not summaries:
        raise CountError(f"{directory}/.turbo/runs holds no summary; run turbo with --summarize")
    newest = max(summaries, key=lambda path: path.stat().st_mtime_ns)
    execution = json.loads(newest.read_text(encoding="utf-8"))["execution"]
    what = f"turbo tasks, {execution['cached']} of them from its cache"
    return [Record("checked", execution["attempted"], what)]


def run_discovered(directory: str, pattern: str) -> list[Record]:
    """Runs `unittest discover` here and reports what ran; CountError when a test fails."""
    output = os.environ.pop(COUNTS_VARIABLE, None)
    try:
        suite = unittest.TestLoader().discover(directory, pattern)
        result = unittest.TextTestRunner().run(suite)
    finally:
        if output is not None:
            os.environ[COUNTS_VARIABLE] = output
    if not result.wasSuccessful():
        raise CountError(f"tests under {directory} failed")
    return tests_and_skips(result.testsRun, len(result.skipped))


def run_test_file(path: str, report: str) -> int:
    """Runs one unittest file as `python3 FILE` does and writes its counts to REPORT."""
    file = Path(path).resolve()
    sys.argv = [str(file)]
    sys.path.insert(0, str(file.parent))
    specification = importlib.util.spec_from_file_location("__gate_test__", file)
    if specification is None or specification.loader is None:
        raise CountError(f"{path} is not a Python file")
    module = importlib.util.module_from_spec(specification)
    sys.modules["__gate_test__"] = module
    specification.loader.exec_module(module)
    suite = unittest.defaultTestLoader.loadTestsFromModule(module)
    result = unittest.TextTestRunner().run(suite)
    Path(report).write_text(json.dumps([result.testsRun, len(result.skipped)]), encoding="utf-8")
    return 0 if result.wasSuccessful() else 1


def run_test_files(paths: list[str]) -> list[Record]:
    environment = {name: value for name, value in os.environ.items() if name != COUNTS_VARIABLE}
    total = skipped = 0
    with tempfile.TemporaryDirectory() as work:
        for path in paths:
            report = Path(work) / "report.json"
            command = [sys.executable, str(Path(__file__).resolve()), "test-file", path]
            result = run_process([*command, str(report)], env=environment)
            if result.returncode != 0:
                raise CountError(f"{path} failed with exit {result.returncode}")
            ran, left_out = json.loads(report.read_text(encoding="utf-8"))
            if ran == 0:
                raise CountError(f"{path} holds no test")
            total, skipped = total + ran, skipped + left_out
    return tests_and_skips(total, skipped)


def text_record(kind: str, words: list[str]) -> list[Record]:
    return [parse_record(" ".join([kind, *words]))]


REPORTS: dict[str, Callable[[list[str]], list[Record]]] = {
    "files": lambda words: [Record("checked", len(repository_files(words[1:])), words[0])],
    "lines": lambda words: [
        Record("checked", sum(bool(line.strip()) for line in sys.stdin), " ".join(words))
    ],
    "cargo-targets": lambda words: [Record("checked", cargo_targets(words[0]), "cargo targets")],
    "cargo-tests": lambda words: [Record("checked", cargo_tests(words[0], words[1:]), "tests")],
    "junit": junit_records,
    "junit-of": lambda words: junit_records(words[1:], words[0]),
    "jest": lambda words: jest_records(words[0]),
    "playwright": lambda words: playwright_records(words[0]),
    "playwright-shard": lambda words: playwright_shard_records(*words),
    "playwright-covered": lambda words: playwright_covered_records(*words),
    "turbo": lambda words: turbo_records(words[0]),
    "tests": run_test_files,
    "discover": lambda words: run_discovered(*words),
}


def or_empty(reason: str, report: str, words: list[str]) -> list[Record]:
    try:
        records = REPORTS[report](words)
    except FileNotFoundError:
        records = []
    if sum(record.number for record in records) == 0:
        return [parse_record(f"empty {reason}")]
    return records


def main(argv: list[str]) -> int:
    try:
        match argv:
            case ["finish", step, settings]:
                return finish(step, settings)
            case ["test-file", path, report]:
                return run_test_file(path, report)
            case ["find-covered", path, repeats, projects, *specs] if specs:
                number = covered_tests(path, repeats, projects, *specs)
                print(number)
                return 0 if number else 1
            case [kind, *words] if kind in KINDS and words:
                add(*text_record(kind, words))
            case ["--or-empty", reason, report, *words] if report in REPORTS and words:
                add(*or_empty(reason, report, words))
            case [report, *words] if report in REPORTS and words:
                add(*REPORTS[report](words))
            case _:
                print(__doc__, file=sys.stderr)
                return USAGE_EXIT
    except (CountError, OSError, KeyError, ValueError, expat.ExpatError) as error:
        print(f"gate: cannot count: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
