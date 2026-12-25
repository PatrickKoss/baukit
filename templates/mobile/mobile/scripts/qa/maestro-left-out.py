"""Name the flows in `.maestro` that a run leaves out, and stop the run when one is generated.

Usage: maestro-left-out.py [--partial] FLOW... -- [ALLOWED_FLOW...]

Paths are relative to `mobile/`, the working directory. A flow that a running flow opens with
`runFlow` is not left out. ALLOWED_FLOW is an entry of `qa_maestro_left_out` in local.sh. With
`--partial` the run goes on whatever it leaves out.
"""

import importlib
import sys
from pathlib import Path

sys.dont_write_bytecode = True
waits = importlib.import_module("maestro-waits")

STOPPED = 1
USAGE_ERROR = 2
SEPARATOR = "--"
PARTIAL = "--partial"
FLOWS = Path(".maestro")
SETTING = "qa_maestro_left_out"
GENERATED = "@generated"


def is_generated(flow: Path) -> bool:
    for line in waits.read_lines(flow):
        if not line.startswith("#"):
            return False
        if GENERATED in line:
            return True
    return False


def top_level_flows() -> dict[Path, Path]:
    return {
        path.resolve(): path
        for path in sorted(FLOWS.glob("*"))
        if path.suffix in waits.FLOW_SUFFIXES and path.stem != waits.CONFIG_STEM and path.is_file()
    }


def names(flows: list[Path]) -> str:
    return ", ".join(map(str, flows))


def check(running: list[str], allowed: list[str], partial: bool) -> int:
    flows = top_level_flows()
    unknown = [entry for entry in allowed if Path(entry).resolve() not in flows]
    if unknown:
        print(
            f"qa: {SETTING} names {', '.join(unknown)}, but mobile/{FLOWS} has no such flow."
            f" Write entries like {FLOWS}/smoke.yaml",
            file=sys.stderr,
        )
        return USAGE_ERROR
    ran = {flow for flow, _ in waits.flow_tree([Path(flow) for flow in running])}
    left_out = {resolved: flow for resolved, flow in flows.items() if resolved not in ran}
    if not left_out:
        return 0
    print(f"qa: this run leaves out {names(list(left_out.values()))}", file=sys.stderr)
    expected = {Path(entry).resolve() for entry in allowed}
    missed = [
        flow
        for resolved, flow in left_out.items()
        if resolved not in expected and is_generated(flow)
    ]
    if partial or not missed:
        return 0
    print(
        f"qa: stopped, because nothing would run the generated {names(missed)}."
        " If its header has no tags, run the command in its first line."
        " Then let the tag filter in qa_maestro_args or in the Maestro config file admit it,"
        " or add it to qa_maestro_flows or qa_maestro_shards."
        f" If another step runs it, name it in {SETTING} in mobile/scripts/qa/local.sh."
        " To try a single flow by hand, set BAUKIT_QA_MAESTRO_PARTIAL=1",
        file=sys.stderr,
    )
    return STOPPED


def main(arguments: list[str]) -> int:
    partial = arguments[:1] == [PARTIAL]
    paths = arguments[1:] if partial else arguments
    if SEPARATOR not in paths:
        print(f"usage: {sys.argv[0]} [{PARTIAL}] FLOW... -- [ALLOWED_FLOW...]", file=sys.stderr)
        return USAGE_ERROR
    split = paths.index(SEPARATOR)
    try:
        return check(paths[:split], paths[split + 1 :], partial)
    except waits.FlowError as error:
        print(f"qa: {error}", file=sys.stderr)
        return USAGE_ERROR


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
