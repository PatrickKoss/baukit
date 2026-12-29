"""Fail when a saved logcat holds a crash or a JavaScript error of the app under test.

Usage: android-app-log.py LOGCAT APP_ID [PID...]
       android-app-log.py --apksim LOG APP_ID

LOGCAT is the output of `logcat -v threadtime`. PID names the app's processes that were running
before the log started. ActivityManager logs every later one. A log that is missing, empty or
shows no process of the app fails, because it proves nothing. LOG is what apksim prints while it
runs the app. It holds no other process, so its lines name none.
"""

import re
import sys
from pathlib import Path

USAGE_ERROR = 2
MIN_ARGUMENTS = 2
CRASH = "FATAL EXCEPTION"
LINE = re.compile(
    r"^\d\d-\d\d [\d:.]+ +(?P<pid>\d+) +\d+ (?P<level>[VDIWEF]) (?P<tag>.*?) *: (?P<message>.*)$"
)
APKSIM = "--apksim"
APKSIM_LINE = re.compile(r"^(?P<level>[VDIWEF])/(?P<tag>.*?) *: (?P<message>.*)$")
STARTED = re.compile(r"^Start proc (?P<pid>\d+):(?P<process>[^/ ]+)")


class LogError(Exception):
    pass


def read_lines(path: Path) -> list[str]:
    try:
        lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
    except OSError as error:
        raise LogError(f"cannot read the device log: {error}") from error
    if not any(line.strip() for line in lines):
        raise LogError(f"the device log {path} is empty")
    return lines


def is_app_error(line: re.Match[str]) -> bool:
    if line["tag"] == "ReactNativeJS":
        return line["level"] in "EF"
    return line["tag"] == "AndroidRuntime" and line["message"].startswith(CRASH)


def app_errors(path: Path, app_id: str, running: set[str]) -> list[str]:
    own = set(running)
    seen = bool(own)
    errors = []
    for text in read_lines(path):
        line = LINE.match(text)
        if line is None:
            continue
        started = STARTED.match(line["message"]) if line["tag"] == "ActivityManager" else None
        if started is not None:
            # Android reuses pids, so the last start decides who owns one.
            own.discard(started["pid"])
            if started["process"].partition(":")[0] == app_id:
                own.add(started["pid"])
                seen = True
        elif line["pid"] in own and is_app_error(line):
            errors.append(text)
    if not seen:
        raise LogError(f"the device log {path} shows no process of {app_id}")
    return errors


def apksim_errors(path: Path, app_id: str) -> list[str]:
    lines = [line for line in map(APKSIM_LINE.match, read_lines(path)) if line is not None]
    if not lines:
        raise LogError(f"the device log {path} shows no process of {app_id}")
    return [line.string for line in lines if is_app_error(line)]


def main(arguments: list[str]) -> int:
    on_apksim = arguments[:1] == [APKSIM]
    arguments = arguments[on_apksim:]
    if len(arguments) < MIN_ARGUMENTS:
        print(f"usage: {sys.argv[0]} LOGCAT APP_ID [PID...]", file=sys.stderr)
        return USAGE_ERROR
    log, app_id, *running = arguments
    try:
        errors = (
            apksim_errors(Path(log), app_id)
            if on_apksim
            else app_errors(Path(log), app_id, set(running))
        )
    except LogError as error:
        print(f"qa: {error}", file=sys.stderr)
        return 1
    if not errors:
        return 0
    print(f"qa: {app_id} logged {len(errors)} errors during the run:", file=sys.stderr)
    print("\n".join(errors), file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
