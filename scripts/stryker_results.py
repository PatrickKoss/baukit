"""The Stryker results that nightly runs keep for each other, and the job summary of one run.

Each nightly shard uploads an artifact with the incremental files of its packages. The Actions cache
evicts entries within a day once the repository is over its size limit, artifacts stay.
"""

from __future__ import annotations

import io
import json
import subprocess
import zipfile
from collections import Counter
from pathlib import Path, PurePosixPath

from process_runner import run_process

ARTIFACT = "stryker-incremental"
PACKAGES = PurePosixPath("typescript", "packages")
TIMING = PurePosixPath(".ci-gate", "mutants", "timing.json")
BRANCH = "main"
SUMMARY_SURVIVORS = 50
SUMMARY_LINE_LENGTH = 160


def incremental_file(package: str) -> PurePosixPath:
    return PACKAGES / package / "reports" / "stryker-incremental.json"


def gh_api(path: str) -> bytes:
    return run_process(["gh", "api", path], stdout=subprocess.PIPE, check=True).stdout


def newest_artifact(repository: str, name: str) -> dict | None:
    """The newest one of the main branch. A pull request from a fork may use the same names."""
    listed = json.loads(gh_api(f"repos/{repository}/actions/artifacts?name={name}&per_page=100"))
    usable = [
        artifact
        for artifact in listed["artifacts"]
        if not artifact["expired"]
        and artifact["workflow_run"]["head_branch"] == BRANCH
        and artifact["workflow_run"]["head_repository_id"]
        == artifact["workflow_run"]["repository_id"]
    ]
    return max(usable, key=lambda artifact: artifact["created_at"], default=None)


def restore(root: Path, repository: str, shard: int, shards: int, packages: list[str]) -> None:
    """Write the newest results of `packages`, from whichever shard tested them last."""
    found = [
        (artifact, number)
        for number in range(1, shards + 1)
        if (artifact := newest_artifact(repository, f"{ARTIFACT}-{number}"))
    ]
    restored: set[str] = set()
    for artifact, number in sorted(found, key=lambda entry: entry[0]["created_at"]):
        content = gh_api(f"repos/{repository}/actions/artifacts/{artifact['id']}/zip")
        with zipfile.ZipFile(io.BytesIO(content)) as archive:
            names = set(archive.namelist())
            if not any(PurePosixPath(name).is_relative_to(PACKAGES) for name in names):
                raise SystemExit(f"stryker results: {artifact['name']} holds no results: {names}")
            wanted = {incremental_file(package): package for package in packages}
            if number == shard:
                wanted[TIMING] = ""
            for path, package in wanted.items():
                if str(path) not in names:
                    continue
                target = root / path
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(archive.read(str(path)))
                restored |= {package} - {""}
        print(f"stryker results: read {artifact['name']} of {artifact['created_at']}")
    missing = sorted(set(packages) - restored)
    print(f"stryker results: restored {len(restored)} of {len(packages)} packages")
    if missing:
        print(f"stryker results: these start from nothing: {', '.join(missing)}")


def saved_results(root: Path, package: str) -> int:
    path = root / incremental_file(package)
    if not path.is_file():
        return 0
    files = json.loads(path.read_text()).get("files", {})
    return sum(len(entry["mutants"]) for entry in files.values())


def unit_tests(package: Path) -> dict[str, str]:
    return {
        path.relative_to(package).as_posix(): path.read_text(encoding="utf-8")
        for path in package.glob("src/**/*.test.ts*")
        if ".browser.test." not in path.name
    }


def prepare_saved_results(root: Path, package: str) -> int:
    """Forget the survivors whose tests may have changed, and which run tested the others.

    Stryker knows no covering tests for a static mutant, one in code that runs at import, so it
    keeps `Survived` although a new test catches it. A mutant without a duration was not tested by
    the run that saved it last. Returns how many survivors the next run tests again.
    """
    path = root / incremental_file(package)
    if not path.is_file():
        return 0
    report = json.loads(path.read_text(encoding="utf-8"))
    tested = {name: entry.get("source") for name, entry in report.get("testFiles", {}).items()}
    changed = tested != unit_tests(root / PACKAGES / package)
    forgotten = 0
    for entry in report.get("files", {}).values():
        kept = [
            {key: value for key, value in mutant.items() if key != "duration"}
            for mutant in entry["mutants"]
            if not (changed and mutant.get("static") and mutant["status"] == "Survived")
        ]
        forgotten += len(entry["mutants"]) - len(kept)
        entry["mutants"] = kept
    path.write_text(json.dumps(report), encoding="utf-8")
    return forgotten


def tested_mutants(root: Path, package: str) -> int:
    """How many saved results are from the run since `prepare_saved_results`."""
    path = root / incremental_file(package)
    if not path.is_file():
        return 0
    files = json.loads(path.read_text(encoding="utf-8")).get("files", {})
    return sum("duration" in mutant for entry in files.values() for mutant in entry["mutants"])


def one_line(text: str) -> str:
    flat = " ".join(text.split()).replace("`", "'")
    return flat if len(flat) <= SUMMARY_LINE_LENGTH else f"{flat[:SUMMARY_LINE_LENGTH]}..."


def job_summary(
    title: str, reports: dict[str, dict], untested: dict[str, int], survivors: list[str]
) -> str:
    """Markdown of bounded size: a row per package and the first survivors."""
    lines = [f"## {title}", ""]
    if untested:
        lines += ["**Not every mutant was tested.** The next night continues.", ""]
    lines += ["| Package | Mutants | Killed | Timeout | Survived | No coverage |"]
    lines += ["| --- | ---: | ---: | ---: | ---: | ---: |"]
    for package, report in sorted(reports.items()):
        count = Counter(
            mutant.get("status")
            for entry in report.get("files", {}).values()
            for mutant in entry["mutants"]
        )
        cells = [count[status] for status in ("Killed", "Timeout", "Survived", "NoCoverage")]
        lines.append(f"| {package} | {' | '.join(map(str, [count.total(), *cells]))} |")
    for package, saved in sorted(untested.items()):
        lines.append(f"| {package} | not finished, {saved} results saved | | | | |")
    if survivors:
        shown = survivors[:SUMMARY_SURVIVORS]
        lines += ["", f"First {len(shown)} of {len(survivors)} survivors:", ""]
        lines += [f"- `{one_line(survivor)}`" for survivor in shown]
        if left_out := len(survivors) - len(shown):
            lines += ["", f"{left_out} more survivors are in the job log."]
    return "\n".join(lines) + "\n"
