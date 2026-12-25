"""Print the Maestro flows that `--include-tags` and `--exclude-tags` select, one per line.

Usage: maestro-tags.py FLOW_OR_FOLDER... -- MAESTRO_TEST_ARGUMENT...

Maestro 2.8.0 ignores both options when `maestro test` gets one flow file, so run-maestro.sh
filters the flows it runs one at a time. A `--config` file adds its `includeTags` and
`excludeTags`, as Maestro does. A flow's tags are the `tags:` of its first YAML document.
A folder stands for the flows that Maestro runs in it: those that `flows` in the `--config` file or
in the folder's own config file matches, by default the ones directly in the folder.
"""

import re
import sys
from dataclasses import dataclass
from pathlib import Path

NO_MATCH = 1
USAGE_ERROR = 2
SEPARATOR = "--"
OPTIONS = {"--include-tags": "include", "--exclude-tags": "exclude", "--config": "config"}
DOCUMENT_END = re.compile(r"^---\s*$")
TOP_LEVEL_KEY = re.compile(r"^(?P<key>[A-Za-z][\w-]*) *:(?: +(?P<value>.*))?$")
LIST_ITEM = re.compile(r"^ *- +(?P<value>.*)$")
COMMENT = re.compile(r"(?:^| )#.*$")
QUOTES = "'\""
FLOW_SUFFIXES = (".yaml", ".yml")
CONFIG_STEM = "config"
DIRECT_CHILDREN = frozenset({"*"})
GLOB_PART = re.compile(r"\*\*|\*|\?|[^*?]+")
GLOB_PATTERNS = {"**": ".*", "*": "[^/]*", "?": "[^/]"}


class TagError(Exception):
    pass


@dataclass(frozen=True)
class Selection:
    include: frozenset[str]
    exclude: frozenset[str]

    def admits(self, tags: set[str]) -> bool:
        if self.include and not tags & self.include:
            return False
        return not tags & self.exclude

    def describe(self) -> str:
        return f"include: {listing(self.include)}; exclude: {listing(self.exclude)}"


def listing(tags: frozenset[str]) -> str:
    return ", ".join(sorted(tags)) or "none"


def unquote(value: str) -> str:
    value = value.strip()
    if len(value) > 1 and value[0] == value[-1] and value[0] in QUOTES:
        return value[1:-1]
    return value


def items(value: str) -> set[str]:
    return {tag for tag in (unquote(item) for item in value.split(",")) if tag}


def first_document(path: Path) -> list[str]:
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except (OSError, UnicodeDecodeError) as error:
        raise TagError(f"cannot read {path}: {error}") from error
    document = []
    for line in lines:
        if DOCUMENT_END.match(line):
            break
        document.append(COMMENT.sub("", line).rstrip())
    return document


def flow_sequence(value: str, rest: list[str], where: str) -> set[str]:
    text = " ".join([value, *rest])
    if "]" not in text:
        raise TagError(f"{where} has no closing ]")
    return items(text[1 : text.index("]")])


def block_list(rest: list[str]) -> set[str]:
    tags = set()
    for line in rest:
        item = LIST_ITEM.match(line)
        if item is None and line.strip():
            break
        if item is not None and unquote(item["value"]):
            tags.add(unquote(item["value"]))
    return tags


def list_value(path: Path, key: str) -> set[str]:
    document = first_document(path)
    for index, line in enumerate(document):
        match = TOP_LEVEL_KEY.match(line)
        if match is None or match["key"] != key:
            continue
        value, rest = (match["value"] or "").strip(), document[index + 1 :]
        if value.startswith("["):
            return flow_sequence(value, rest, f"{key} in {path}")
        return {unquote(value)} if value else block_list(rest)
    return set()


def option_values(arguments: list[str]) -> dict[str, list[str]]:
    values: dict[str, list[str]] = {name: [] for name in OPTIONS.values()}
    pending = ""
    for argument in arguments:
        if pending:
            values[pending].append(argument)
            pending = ""
            continue
        option, equals, value = argument.partition("=")
        name = OPTIONS.get(option, "")
        if name and equals:
            values[name].append(value)
        else:
            pending = name
    return values


def selection(arguments: list[str]) -> Selection:
    values = option_values(arguments)
    include = {tag for value in values["include"] for tag in items(value)}
    exclude = {tag for value in values["exclude"] for tag in items(value)}
    for config in values["config"]:
        include |= list_value(Path(config), "includeTags")
        exclude |= list_value(Path(config), "excludeTags")
    return Selection(frozenset(include), frozenset(exclude))


def folder_configs(folder: Path) -> list[str]:
    configs = (folder / f"{CONFIG_STEM}{suffix}" for suffix in FLOW_SUFFIXES)
    return [str(config) for config in configs if config.is_file()][:1]


def matches(glob: str, name: str) -> bool:
    parts = GLOB_PART.findall(glob)
    pattern = "".join(GLOB_PATTERNS.get(part, re.escape(part)) for part in parts)
    return re.fullmatch(pattern, name) is not None


def folder_flows(folder: Path, configs: list[str]) -> list[str]:
    globs = {glob for config in configs for glob in list_value(Path(config), "flows")}
    return sorted(
        str(path)
        for path in folder.rglob("*")
        if path.suffix in FLOW_SUFFIXES
        and path.stem != CONFIG_STEM
        and path.is_file()
        and any(
            matches(glob, path.relative_to(folder).as_posix()) for glob in globs or DIRECT_CHILDREN
        )
    )


def expanded(arguments: list[str], options: list[str]) -> tuple[list[str], list[str]]:
    """Lists the flows of each folder and adds the config file that Maestro finds there."""
    configs = option_values(options)["config"]
    flows = []
    for argument in arguments:
        if not Path(argument).is_dir():
            flows.append(argument)
            continue
        if not configs:
            configs = folder_configs(Path(argument))
            options = [*options, *(f"--config={config}" for config in configs)]
        flows += folder_flows(Path(argument), configs)
    return flows, options


def main(arguments: list[str]) -> int:
    if SEPARATOR not in arguments:
        print(
            f"usage: {sys.argv[0]} FLOW_OR_FOLDER... -- MAESTRO_TEST_ARGUMENT...", file=sys.stderr
        )
        return USAGE_ERROR
    split = arguments.index(SEPARATOR)
    try:
        flows, options = expanded(arguments[:split], arguments[split + 1 :])
        chosen = selection(options)
        selected = [flow for flow in flows if chosen.admits(list_value(Path(flow), "tags"))]
    except TagError as error:
        print(f"qa: {error}", file=sys.stderr)
        return USAGE_ERROR
    if not selected:
        print(
            f"qa: Include / Exclude tags did not match any of the {len(flows)} flows"
            f" ({chosen.describe()})",
            file=sys.stderr,
        )
        return NO_MATCH
    print("\n".join(selected))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
