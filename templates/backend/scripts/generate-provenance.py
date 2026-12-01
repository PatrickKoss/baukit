#!/usr/bin/env python3
"""Writes the SLSA v1 provenance predicate for one release image.

cosign wraps the predicate in an in-toto statement whose subject is the image digest:
`cosign attest --type slsaprovenance1 --predicate <file> <repository>@<digest>`.
Inside GitHub Actions the builder id and invocation id come from the workflow environment;
anywhere else the predicate names a local builder, so a reader can tell the two apart.
"""

import argparse
import json
import os
import re
import sys
from collections.abc import Mapping
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path

PREDICATE_TYPE = "https://slsa.dev/provenance/v1"
BUILD_TYPE = (
    "https://github.com/PatrickKoss/baukit/blob/main/docs/guide/deploying.md#build-provenance"
)
LOCAL_BUILDER = "urn:baukit:builder:local"
DIGEST = re.compile(r"^sha256:([0-9a-f]{64})$")
COMMIT = re.compile(r"^[0-9a-f]{40}$")


def builder(environment: Mapping[str, str]) -> tuple[str, str | None]:
    """Returns the builder id and the invocation id of the current run."""
    server = environment.get("GITHUB_SERVER_URL")
    workflow = environment.get("GITHUB_WORKFLOW_REF")
    if not (server and workflow):
        return LOCAL_BUILDER, None
    run = environment.get("GITHUB_RUN_ID")
    repository = environment.get("GITHUB_REPOSITORY")
    invocation = None
    if run and repository:
        attempt = environment.get("GITHUB_RUN_ATTEMPT", "1")
        invocation = f"{server}/{repository}/actions/runs/{run}/attempts/{attempt}"
    return f"{server}/{workflow}", invocation


@dataclass(frozen=True)
class Build:
    image: str
    process: str
    repository: str
    commit: str


def predicate(build: Build, environment: Mapping[str, str], started: datetime) -> dict:
    image, process, repository, commit = build.image, build.process, build.repository, build.commit
    repository_name, _, digest = image.partition("@")
    match = DIGEST.match(digest)
    if not repository_name or match is None:
        raise ValueError(f"image must be <repository>@sha256:<hex>, got {image!r}")
    if COMMIT.match(commit) is None:
        raise ValueError(f"commit must be a full 40 character SHA-1, got {commit!r}")
    builder_id, invocation = builder(environment)
    metadata = {"startedOn": started.astimezone(UTC).strftime("%Y-%m-%dT%H:%M:%SZ")}
    if invocation:
        metadata["invocationId"] = invocation
    external = {"repository": repository, "process": process}
    if environment.get("GITHUB_REF"):
        external["ref"] = environment["GITHUB_REF"]
    return {
        "buildDefinition": {
            "buildType": BUILD_TYPE,
            "externalParameters": external,
            "resolvedDependencies": [
                {"uri": f"git+{repository}@{commit}", "digest": {"gitCommit": commit}}
            ],
        },
        "runDetails": {
            "builder": {"id": builder_id},
            "metadata": metadata,
            "byproducts": [{"name": "image", "uri": image, "digest": {"sha256": match.group(1)}}],
        },
    }


def main(argv: list[str], environment: Mapping[str, str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", required=True, help="<repository>@sha256:<digest>")
    parser.add_argument("--process", required=True, help="Dockerfile target of the image")
    parser.add_argument("--repository", required=True, help="source repository URL")
    parser.add_argument("--commit", required=True, help="full commit SHA of the build")
    parser.add_argument("--output", required=True, type=Path)
    arguments = parser.parse_args(argv)
    try:
        build = Build(
            image=arguments.image,
            process=arguments.process,
            repository=arguments.repository,
            commit=arguments.commit,
        )
        document = predicate(build, environment, datetime.now(UTC))
    except ValueError as error:
        print(f"generate-provenance: {error}", file=sys.stderr)
        return 2
    arguments.output.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:], os.environ))
