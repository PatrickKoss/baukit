"""Reject Maestro steps that hide a failure or break with the layout.

Usage: maestro-lint.py FLOW...

The rejected steps are taps by coordinate or index, `optional`, and `waitForAnimationToEnd`.
"""

import re
import sys
from dataclasses import dataclass
from pathlib import Path

USAGE_ERROR = 2
TAPS = frozenset({"tapOn", "doubleTapOn", "longPressOn"})
DOCUMENT_START = "---"
WAIT = "waitForAnimationToEnd"
# The keys below these hold variable names, not command options.
VARIABLES = frozenset({"env"})
STRING = re.compile(r"\"(?:[^\"\\]|\\.)*\"|'(?:[^']|'')*'")
COMMENT = re.compile(r"(?:^| )#.*$")
INDENT = re.compile(r"^ *(?:- +)*")
KEY = re.compile(r"(?:^|(?<=[{,\[])) *(?P<key>[A-Za-z][\w-]*) *:(?= |$)")
BLOCK_SCALAR = re.compile(r"[:-] +[|>][+-]?\d?[+-]?$")


@dataclass(frozen=True)
class Key:
    column: int
    name: str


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


def keys_of(content: str, column: int) -> list[Key]:
    """Lists the keys of one line. Each open brace moves a key one column in, like a nested line."""
    if content == WAIT:
        return [Key(column, WAIT)]
    keys = []
    for match in KEY.finditer(content):
        before = content[: match.start("key")]
        keys.append(Key(column + before.count("{") - before.count("}"), match["key"]))
    return keys


def line_findings(text: str, parents: list[Key]) -> list[str]:
    line = COMMENT.sub("", STRING.sub(bare, text)).rstrip()
    prefix = INDENT.match(line)
    column = prefix.end() if prefix else 0
    content = line[column:]
    if not content:
        return []
    findings = []
    for key in keys_of(content, column):
        while parents and parents[-1].column >= key.column:
            parents.pop()
        parents.append(key)
        rule = broken_rule([parent.name for parent in parents])
        if rule is not None:
            findings.append(rule)
    return findings


def rule_findings(flow: Path) -> list[str]:
    parents: list[Key] = []
    scalar_indent: int | None = None
    findings = []
    for number, text in enumerate(flow.read_text(encoding="utf-8").splitlines(), start=1):
        indent = len(text) - len(text.lstrip(" "))
        if scalar_indent is not None and (not text.strip() or indent > scalar_indent):
            continue
        if text.startswith(DOCUMENT_START):
            parents.clear()
        scalar_indent = indent if BLOCK_SCALAR.search(text.rstrip()) else None
        findings += [f"{flow}:{number}: {rule}" for rule in line_findings(text, parents)]
    return findings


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
