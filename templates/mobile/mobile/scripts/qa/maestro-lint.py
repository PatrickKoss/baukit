"""Reject Maestro steps that hide a failure or break with the layout.

Usage: maestro-lint.py FLOW...

The rejected steps are taps by coordinate or index, `optional`, `waitForAnimationToEnd`, and
`launchApp` with `clearState: true` and without `stopApp: false`.
"""

import re
import sys
from dataclasses import dataclass
from pathlib import Path

USAGE_ERROR = 2
TAPS = frozenset({"tapOn", "doubleTapOn", "longPressOn"})
DOCUMENT_START = "---"
WAIT = "waitForAnimationToEnd"
LAUNCH = "launchApp"
SECOND_STOP = f"{LAUNCH} with clearState stops the app a second time; add `stopApp: false`"
# The keys below these hold variable names, not command options.
VARIABLES = frozenset({"env"})
STRING = re.compile(r"\"(?:[^\"\\]|\\.)*\"|'(?:[^']|'')*'")
COMMENT = re.compile(r"(?:^| )#.*$")
INDENT = re.compile(r"^ *(?:- +)*")
KEY = re.compile(r"(?:^|(?<=[{,\[])) *(?P<key>[A-Za-z][\w-]*) *:(?= +(?P<value>[^\s,}]+)| |$)")
BLOCK_SCALAR = re.compile(r"[:-] +[|>][+-]?\d?[+-]?$")


@dataclass(frozen=True)
class Key:
    line: int
    column: int
    name: str
    value: str


def bare(match: re.Match[str]) -> str:
    """Keeps a quoted word, so a quoted key still reads as one, and blanks any other string."""
    content = match[0][1:-1]
    return content if re.fullmatch(r"[A-Za-z]\w*", content) else "_"


def broken_rule(path: list[str]) -> str | None:
    name, parents = path[-1], path[:-1]
    if VARIABLES.intersection(parents):
        return None
    if name == WAIT:
        return f"{WAIT} passes when the animation never ends; wait for an element instead"
    if name == "optional":
        return "optional steps hide a failure"
    tap = next((parent for parent in parents if parent in TAPS), None)
    if tap and name == "point":
        return f"{tap} by coordinate breaks with the layout; use an id or text"
    if tap and name == "index":
        return f"{tap} by index breaks with the order on screen; use an id or text"
    return None


def stops_twice(options: dict[str, str]) -> bool:
    return options.get("clearState") == "true" and options.get("stopApp") != "false"


def keys_of(content: str, line: int, column: int) -> list[Key]:
    """Lists the keys of one line. Each open brace moves a key one column in, like a nested line."""
    if content == WAIT:
        return [Key(line, column, WAIT, "")]
    keys = []
    for match in KEY.finditer(content):
        before = content[: match.start("key")]
        depth = before.count("{") - before.count("}")
        keys.append(Key(line, column + depth, match["key"], match["value"] or ""))
    return keys


def paths_of(text: str, line: int, parents: list[Key]) -> list[list[Key]]:
    """Lists each key of one line below its parents, and leaves the last path in `parents`."""
    bared = COMMENT.sub("", STRING.sub(bare, text)).rstrip()
    prefix = INDENT.match(bared)
    column = prefix.end() if prefix else 0
    content = bared[column:]
    if not content:
        return []
    paths = []
    for key in keys_of(content, line, column):
        while parents and parents[-1].column >= key.column:
            parents.pop()
        parents.append(key)
        paths.append(list(parents))
    return paths


def flow_paths(flow: Path) -> list[list[Key]]:
    parents: list[Key] = []
    scalar_indent: int | None = None
    paths = []
    for number, text in enumerate(flow.read_text(encoding="utf-8").splitlines(), start=1):
        indent = len(text) - len(text.lstrip(" "))
        if scalar_indent is not None and (not text.strip() or indent > scalar_indent):
            continue
        if text.startswith(DOCUMENT_START):
            parents.clear()
        scalar_indent = indent if BLOCK_SCALAR.search(text.rstrip()) else None
        paths += paths_of(text, number, parents)
    return paths


def rule_findings(flow: Path) -> list[str]:
    findings = []
    launches: dict[Key, dict[str, str]] = {}
    for path in flow_paths(flow):
        key = path[-1]
        rule = broken_rule([parent.name for parent in path])
        if rule is not None:
            findings.append((key.line, rule))
        if key.name == LAUNCH:
            launches[key] = {}
        elif len(path) > 1 and path[-2] in launches:
            launches[path[-2]][key.name] = key.value
    stopped_twice = [key.line for key, options in launches.items() if stops_twice(options)]
    findings += [(line, SECOND_STOP) for line in stopped_twice]
    return [f"{flow}:{line}: {rule}" for line, rule in sorted(findings)]


def main(arguments: list[str]) -> int:
    if not arguments:
        print(f"usage: {sys.argv[0]} FLOW...", file=sys.stderr)
        return USAGE_ERROR
    findings = [finding for flow in arguments for finding in rule_findings(Path(flow))]
    if not findings:
        return 0
    print("\n".join(findings), file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
