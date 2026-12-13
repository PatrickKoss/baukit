"""Fail when macOS wrote a crash report of the app under test during the run.

Usage: ios-app-crashes.py REPORTS_DIR BUNDLE_ID UDID STARTED_FILE KEEP_DIR

A report counts when it names BUNDLE_ID, comes from the Simulator UDID and is newer than
STARTED_FILE. KEEP_DIR receives a copy. A start file that is missing fails, because the run then
proves nothing.
"""

import json
import shutil
import sys
from pathlib import Path

USAGE_ERROR = 2
ARGUMENT_COUNT = 5


def is_app_report(path: Path, bundle_id: str, udid: str) -> bool:
    header, _, body = path.read_text(encoding="utf-8", errors="replace").partition("\n")
    try:
        return json.loads(header).get("bundleID") == bundle_id and udid in body
    except json.JSONDecodeError:
        return False


def app_reports(directory: Path, bundle_id: str, udid: str, since: float) -> list[Path]:
    return sorted(
        path
        for path in directory.glob("*.ips")
        if path.stat().st_mtime >= since and is_app_report(path, bundle_id, udid)
    )


def main(arguments: list[str]) -> int:
    if len(arguments) != ARGUMENT_COUNT:
        print(
            f"usage: {sys.argv[0]} REPORTS_DIR BUNDLE_ID UDID STARTED_FILE KEEP_DIR",
            file=sys.stderr,
        )
        return USAGE_ERROR
    directory, bundle_id, udid, started, keep = arguments
    try:
        since = Path(started).stat().st_mtime
    except OSError as error:
        print(f"qa: cannot tell when the run started: {error}", file=sys.stderr)
        return 1
    reports = app_reports(Path(directory), bundle_id, udid, since)
    if not reports:
        return 0
    Path(keep).mkdir(parents=True, exist_ok=True)
    print(f"qa: {bundle_id} crashed during the run:", file=sys.stderr)
    for report in reports:
        print(f"qa: kept {shutil.copy(report, keep)}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
