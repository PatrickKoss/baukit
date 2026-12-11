#!/usr/bin/env python3
"""Check fixtures/platform-api/v1 against the hub's exported OpenAPI document.

`v1/openapi.json` holds the `/platform/v1` paths, and the schemas they reference, cut from the
hub's `backend/openapi.json` at the commit and SHA-256 pinned in scripts/vector-generators.toml.
Every run checks that pin, validates each recorded request and response body in
`v1/responses.json` against the schema of its route and status, and runs `oasdiff breaking` from
the cut at the merge base with origin/main to the cut in the tree and prints what breaks.

`--source FILE` rewrites the cut from an exported hub document whose SHA-256 matches the pin.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import re
import sys
import tempfile
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
REGISTRY = ROOT / "scripts" / "vector-generators.toml"
SPEC = HERE / "v1" / "openapi.json"
RECORDED = HERE / "v1" / "responses.json"
SPEC_PATH = SPEC.relative_to(ROOT).as_posix()
PATH_PREFIX = "/platform/v1/"
JSON_MEDIA = "application/json"
TITLE = "Platform API v1"


class ContractError(Exception):
    pass


def load_process_runner():
    spec = importlib.util.spec_from_file_location(
        "process_runner", ROOT / "scripts" / "process_runner.py"
    )
    if spec is None or spec.loader is None:
        raise ImportError("cannot load scripts/process_runner.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


run_process = load_process_runner().run_process


def pin() -> dict:
    registry = tomllib.loads(REGISTRY.read_text(encoding="utf-8"))
    for generator in registry.get("generator", []):
        if generator["output"] == SPEC_PATH:
            return generator["source"]
    raise ContractError(f"{REGISTRY.name} has no generator for {SPEC_PATH}")


def refs_in(value: object) -> set[str]:
    if isinstance(value, dict):
        found = {value["$ref"]} if isinstance(value.get("$ref"), str) else set()
        for item in value.values():
            found |= refs_in(item)
        return found
    if isinstance(value, list):
        return set().union(*(refs_in(item) for item in value)) if value else set()
    return set()


def resolve(document: dict, ref: str) -> dict:
    target: object = document
    for part in ref.removeprefix("#/").split("/"):
        if not isinstance(target, dict) or part not in target:
            raise ContractError(f"unresolved $ref {ref}")
        target = target[part]
    if not isinstance(target, dict):
        raise ContractError(f"$ref {ref} is not an object")
    return target


def cut(exported: dict, source: dict) -> dict:
    paths = {
        path: item
        for path, item in sorted(exported["paths"].items())
        if path.startswith(PATH_PREFIX)
    }
    pending = sorted(refs_in(paths))
    seen: set[str] = set()
    while pending:
        ref = pending.pop()
        if ref in seen:
            continue
        seen.add(ref)
        pending.extend(refs_in(resolve(exported, ref)) - seen)
    schemas = {
        ref.rsplit("/", 1)[1]: resolve(exported, ref)
        for ref in sorted(seen)
        if ref.startswith("#/components/schemas/")
    }
    components: dict = {"schemas": schemas}
    security = exported.get("components", {}).get("securitySchemes")
    if security:
        components["securitySchemes"] = security
    return {
        "openapi": exported["openapi"],
        "info": {
            "title": TITLE,
            "version": exported["info"]["version"],
            "x-source": {
                "repository": source["repository"],
                "path": source["path"],
                "commit": source["commit"],
                "sha256": source["sha256"],
            },
        },
        "paths": paths,
        "components": components,
    }


def write_cut(source_file: Path, source: dict) -> None:
    raw = source_file.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    if digest != source["sha256"]:
        raise ContractError(
            f"{source_file} has SHA-256 {digest}, the pin in {REGISTRY.name} is "
            f"{source['sha256']}; export the pinned commit or update commit and sha256 together"
        )
    document = cut(json.loads(raw), source)
    SPEC.write_text(json.dumps(document, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


TYPE_CHECKS = {
    "object": lambda value: isinstance(value, dict),
    "array": lambda value: isinstance(value, list),
    "string": lambda value: isinstance(value, str),
    "boolean": lambda value: isinstance(value, bool),
    "integer": lambda value: isinstance(value, int) and not isinstance(value, bool),
    "number": lambda value: isinstance(value, (int, float)) and not isinstance(value, bool),
    "null": lambda value: value is None,
}


def type_matches(expected: str, value: object) -> bool:
    check = TYPE_CHECKS.get(expected)
    if check is None:
        raise ContractError(f"unsupported schema type {expected}")
    return check(value)


def validate(document: dict, schema: dict, value: object, where: str) -> list[str]:
    if "$ref" in schema:
        return validate(document, resolve(document, schema["$ref"]), value, where)
    if "oneOf" in schema:
        matches = [
            option for option in schema["oneOf"] if not validate(document, option, value, where)
        ]
        return [] if len(matches) == 1 else [f"{where}: matches {len(matches)} oneOf branches"]
    types = schema.get("type")
    if types is not None:
        allowed = types if isinstance(types, list) else [types]
        if not any(type_matches(kind, value) for kind in allowed):
            return [f"{where}: expected {'/'.join(allowed)}, got {json.dumps(value)[:60]}"]
    errors = scalar_errors(schema, value, where)
    if isinstance(value, list):
        if len(value) < schema.get("minItems", 0):
            errors.append(f"{where}: fewer than {schema['minItems']} items")
        for index, item in enumerate(value):
            errors += validate(document, schema.get("items", {}), item, f"{where}[{index}]")
    if isinstance(value, dict):
        errors += validate_object(document, schema, value, where)
    return errors


def scalar_errors(schema: dict, value: object, where: str) -> list[str]:
    errors: list[str] = []
    if "enum" in schema and value not in schema["enum"]:
        errors.append(f"{where}: {json.dumps(value)} is not one of {schema['enum']}")
    if isinstance(value, str) and "pattern" in schema and not re.search(schema["pattern"], value):
        errors.append(f"{where}: {value!r} does not match {schema['pattern']}")
    if not type_matches("number", value):
        return errors
    if "minimum" in schema and value < schema["minimum"]:
        errors.append(f"{where}: {value} is below {schema['minimum']}")
    if "maximum" in schema and value > schema["maximum"]:
        errors.append(f"{where}: {value} is above {schema['maximum']}")
    return errors


def validate_object(document: dict, schema: dict, value: dict, where: str) -> list[str]:
    properties = schema.get("properties", {})
    required = schema.get("required", [])
    errors = [f"{where}: missing required {name}" for name in required if name not in value]
    extra = schema.get("additionalProperties", True)
    for name, item in value.items():
        if name in properties:
            errors += validate(document, properties[name], item, f"{where}.{name}")
        elif extra is False:
            errors.append(f"{where}: unexpected property {name}")
        elif isinstance(extra, dict):
            errors += validate(document, extra, item, f"{where}.{name}")
    return errors


def operation(document: dict, method: str, path: str, name: str) -> dict:
    item = document["paths"].get(path, {}).get(method.lower())
    if item is None:
        raise ContractError(f"{name}: {method} {path} is not in {SPEC_PATH}")
    return item


def json_schema(content: dict | None, name: str) -> dict:
    schema = (content or {}).get(JSON_MEDIA, {}).get("schema")
    if schema is None:
        raise ContractError(f"{name}: the spec has no {JSON_MEDIA} schema")
    return schema


def recorded_errors(document: dict, recorded: dict) -> list[str]:
    errors: list[str] = []
    for name, entry in sorted(recorded["responses"].items()):
        if "path" not in entry:
            continue
        responses = operation(document, entry["method"], entry["path"], name)["responses"]
        response = responses.get(str(entry["status"]))
        if response is None:
            errors.append(f"{name}: {entry['method']} {entry['path']} has no {entry['status']}")
            continue
        schema = json_schema(response.get("content"), name)
        errors += validate(document, schema, entry["body"], name)
    for name, entry in sorted(recorded.get("requests", {}).items()):
        body = operation(document, entry["method"], entry["path"], name).get("requestBody", {})
        errors += validate(document, json_schema(body.get("content"), name), entry["body"], name)
    return errors


def pin_errors(document: dict, source: dict) -> list[str]:
    recorded = document.get("info", {}).get("x-source", {})
    return [
        f"{SPEC_PATH} records {key} {recorded.get(key)}, {REGISTRY.name} pins {source[key]}"
        for key in ("commit", "sha256")
        if recorded.get(key) != source[key]
    ]


def git(*args: str):
    return run_process(["git", *args], cwd=ROOT, capture_output=True, text=True)


def base_cut() -> tuple[str, str] | None:
    merge_base = git("merge-base", "HEAD", "origin/main")
    if merge_base.returncode != 0:
        return None
    commit = merge_base.stdout.strip()
    shown = git("show", f"{commit}:{SPEC_PATH}")
    if shown.returncode != 0:
        return None
    return commit, shown.stdout


def oasdiff_breaking() -> None:
    base = base_cut()
    if base is None:
        print(f"platform-api: {SPEC_PATH} is new since the merge base, nothing to diff")
        return
    commit, text = base
    with tempfile.TemporaryDirectory() as work:
        base_file = Path(work) / "base.json"
        base_file.write_text(text, encoding="utf-8")
        script = (
            '. "$0/deploy/lib/tools.sh" && baukit_use_tools "$0" oasdiff && '
            'oasdiff breaking "$1" "$2" --format singleline --fail-on WARN --color never'
        )
        result = run_process(
            ["sh", "-c", script, str(ROOT), str(base_file), str(SPEC)],
            capture_output=True,
            text=True,
        )
    if result.returncode == 0:
        print(f"platform-api: no breaking changes since {commit[:12]}")
        return
    if result.returncode == 1:
        print(f"platform-api: breaking changes since {commit[:12]}, update the clients:")
        print(result.stdout, end="")
        return
    print(result.stdout + result.stderr, end="", file=sys.stderr)
    raise ContractError(f"oasdiff failed with exit code {result.returncode}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, help="the hub's exported backend/openapi.json")
    args = parser.parse_args(argv)
    try:
        source = pin()
        if args.source is not None:
            write_cut(args.source, source)
        document = json.loads(SPEC.read_text(encoding="utf-8"))
        recorded = json.loads(RECORDED.read_text(encoding="utf-8"))
        errors = pin_errors(document, source) + recorded_errors(document, recorded)
        oasdiff_breaking()
    except ContractError as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1
    for error in errors:
        print(f"ERROR: {error}", file=sys.stderr)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
