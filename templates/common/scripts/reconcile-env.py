#!/usr/bin/env python3

import argparse
import re
import sys
from pathlib import Path

ASSIGNMENT = re.compile(rb"^[ \t]*(?:export[ \t]+)?([A-Za-z_][A-Za-z0-9_]*)[ \t]*=")


def assignments(source: bytes) -> dict[bytes, bytes]:
    found: dict[bytes, bytes] = {}
    for line in source.splitlines():
        match = ASSIGNMENT.match(line)
        if match is not None:
            found.setdefault(match.group(1), line)
    return found


def reconcile(example_path: Path, env_path: Path) -> list[str]:
    example = example_path.read_bytes()
    current = env_path.read_bytes() if env_path.exists() else b""
    current_keys = set(assignments(current))
    missing = [(key, line) for key, line in assignments(example).items() if key not in current_keys]
    if not missing:
        return []

    separator = b"" if not current or current.endswith((b"\n", b"\r")) else b"\n"
    addition = b"\n".join(line for _, line in missing) + b"\n"
    env_path.write_bytes(current + separator + addition)
    return [key.decode("ascii") for key, _ in missing]


def stale_keys(example_path: Path, env_path: Path) -> list[str]:
    if not env_path.exists():
        return []
    example_keys = set(assignments(example_path.read_bytes()))
    return [
        key.decode("ascii") for key in assignments(env_path.read_bytes()) if key not in example_keys
    ]


def fill(env_path: Path, key: str, value: str) -> bool:
    current = env_path.read_bytes() if env_path.exists() else b""
    lines = current.splitlines(keepends=True)
    for index, line in enumerate(lines):
        match = ASSIGNMENT.match(line)
        if match is None or match.group(1) != key.encode():
            continue
        if line[match.end() :].strip() not in (b"", b'""', b"''"):
            return False
        ending = line[len(line.rstrip(b"\r\n")) :]
        lines[index] = line[: match.end()] + value.encode() + ending
        env_path.write_bytes(b"".join(lines))
        return True
    separator = b"" if not current or current.endswith((b"\n", b"\r")) else b"\n"
    env_path.write_bytes(current + separator + f"{key}={value}\n".encode())
    return True


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Append assignments missing from a local environment file."
    )
    parser.add_argument("example", type=Path)
    parser.add_argument("env", type=Path)
    parser.add_argument(
        "--fill",
        metavar="KEY=VALUE",
        help="set KEY in the environment file when it is absent or empty; EXAMPLE may be missing",
    )
    args = parser.parse_args()
    filled, _, value = (args.fill or "").partition("=")
    if filled and not args.example.exists():
        if fill(args.env, filled, value):
            print(f"filled {filled}")
        return
    for key in stale_keys(args.example, args.env):
        if key == filled:
            continue
        print(
            f"warning: {args.env} sets {key}, which {args.example} no longer lists",
            file=sys.stderr,
        )
    for key in reconcile(args.example, args.env):
        print(f"added {key}")
    if filled and fill(args.env, filled, value):
        print(f"filled {filled}")


if __name__ == "__main__":
    main()
