"""Verify BuildKit cache scoping in templates/backend/scripts/backend-image-smoke.sh."""

from __future__ import annotations

import os
import shutil
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

ROOT = Path(__file__).resolve().parents[1]
SMOKE_TEMPLATE = ROOT / "templates" / "backend" / "scripts" / "backend-image-smoke.sh"
DOCKER_RETRY = ROOT / "templates" / "common" / "scripts" / "docker-retry.sh"
DOCKER_TEMPLATE = ROOT / "templates" / "backend" / "scripts" / "docker.sh"

DOCKERFILE = """\
FROM rust AS build
RUN cargo build
FROM scratch AS api
ENTRYPOINT ["/app/api"]
FROM scratch AS worker
ENTRYPOINT ["/app/worker"]
FROM scratch AS migrate
ENTRYPOINT ["/app/migrate"]
"""

FAKE_DOCKER = """\
#!/bin/sh
echo "$*" >>"$FAKE/calls"
case $1 in
  build|buildx)
    while [ "$#" -gt 0 ]; do
      case $1 in
        --iidfile) echo "id-$stage" >"$2" ;;
        --target) stage=$2 ;;
      esac
      shift
    done
    ;;
  run)
    echo "$3" >>"$FAKE/started"
    ;;
  exec)
    case "$*" in
      *psql*DROP*) echo dropped >>"$FAKE/dropped" ;;
      *psql*) cat >/dev/null ;;
      *"sh -s 9090") cat >/dev/null ;;
    esac
    ;;
  inspect) echo true ;;
  rm) shift; echo "$*" >"$FAKE/removed" ;;
esac
"""


def render_template(path: Path) -> str:
    text = path.read_text(encoding="utf-8")
    return (
        text.replace("{{ context.app_name }}", "demo")
        .replace("{{ context.app_env }}", "DEMO")
        .replace("{{ context.app_crate }}", "demo")
        .replace("{% if context.postgres_owner_create_role %} CREATEROLE{% endif %}", "")
        .replace("{% raw %}", "")
        .replace("{% endraw %}", "")
    )


class BackendImageSmokeCacheTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name) / "product"
        self.fake = Path(directory.name) / "fake"
        (self.root / "scripts").mkdir(parents=True)
        (self.root / "backend").mkdir()
        self.fake.mkdir()
        (self.root / "scripts" / "backend-image-smoke.sh").write_text(
            render_template(SMOKE_TEMPLATE), encoding="utf-8"
        )
        (self.root / "scripts" / "docker.sh").write_text(
            render_template(DOCKER_TEMPLATE), encoding="utf-8"
        )
        shutil.copy(DOCKER_RETRY, self.root / "scripts")
        (self.root / "baukit.toml").write_text(
            '[app]\nname = "demo"\n[dependencies.baukit]\nsource = "tag"\n',
            encoding="utf-8",
        )
        (self.root / "compose.yaml").write_text("services: {}\n", encoding="utf-8")
        (self.root / "backend" / "Dockerfile").write_text(DOCKERFILE, encoding="utf-8")
        docker = self.fake / "docker"
        docker.write_text(FAKE_DOCKER, encoding="utf-8")
        docker.chmod(0o755)
        sleep = self.fake / "sleep"
        sleep.write_text("#!/bin/sh\n", encoding="utf-8")
        sleep.chmod(0o755)

    def run_smoke(self, **extra_env: str) -> list[str]:
        calls_file = self.fake / "calls"
        if calls_file.exists():
            calls_file.unlink()
        env = {
            **os.environ,
            "PATH": f"{self.fake}{os.pathsep}{os.environ['PATH']}",
            "FAKE": str(self.fake),
        }
        for key in (
            "BAUKIT_BUILDKIT_CACHE_FROM",
            "BAUKIT_BUILDKIT_CACHE_TO",
            "BAUKIT_BUILDX_BUILDER",
        ):
            env.pop(key, None)
        env.update(extra_env)
        result = run_process(
            ["sh", "scripts/backend-image-smoke.sh", "test-postgres"],
            cwd=self.root,
            env=env,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = calls_file.read_text(encoding="utf-8").splitlines()
        return [call for call in calls if " --call=outline " not in call]

    def test_defaults_to_plain_docker_build_when_no_cache_vars_set(self) -> None:
        calls = self.run_smoke()
        builds = [line for line in calls if line.startswith("build ")]
        self.assertEqual(len(builds), 3)
        for line in builds:
            self.assertNotIn("--cache-from", line)
            self.assertNotIn("--cache-to", line)

    def test_scopes_gha_local_and_registry_cache_per_stage(self) -> None:
        cases = [
            (
                "type=gha,scope=auth-img",
                "type=gha,mode=max,scope=auth-img",
                "type=gha,scope=auth-img-{stage}",
                "type=gha,mode=max,scope=auth-img-{stage}",
            ),
            (
                "type=gha",
                "type=gha,mode=max",
                "type=gha,scope=demo-{stage}",
                "type=gha,mode=max,scope=demo-{stage}",
            ),
            (
                "type=local,src=/tmp/bk-cache/",
                "type=local,dest=/tmp/bk-cache/,mode=max",
                "type=local,src=/tmp/bk-cache/{stage}",
                "type=local,dest=/tmp/bk-cache/{stage},mode=max",
            ),
            (
                "type=registry,ref=ghcr.io/org/cache:main",
                "type=registry,ref=ghcr.io/org/cache:main,mode=max",
                "type=registry,ref=ghcr.io/org/cache:main-{stage}",
                "type=registry,ref=ghcr.io/org/cache:main-{stage},mode=max",
            ),
        ]
        for cache_from, cache_to, expected_from, expected_to in cases:
            with self.subTest(cache_from=cache_from):
                calls = self.run_smoke(
                    BAUKIT_BUILDKIT_CACHE_FROM=cache_from,
                    BAUKIT_BUILDKIT_CACHE_TO=cache_to,
                    BAUKIT_BUILDX_BUILDER="baukit-docker-test",
                )
                builds = [line for line in calls if line.startswith("buildx build ")]
                self.assertEqual(len(builds), 3)
                for stage, line in zip(("api", "worker", "migrate"), builds, strict=True):
                    self.assertIn("--load", line)
                    self.assertIn("--builder baukit-docker-test", line)
                    self.assertIn(f"--cache-from {expected_from.format(stage=stage)}", line)
                    self.assertIn(f"--cache-to {expected_to.format(stage=stage)}", line)


if __name__ == "__main__":
    unittest.main()
