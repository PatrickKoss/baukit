#!/usr/bin/env python3
"""Runs backend-image-smoke.sh in a scratch product against a fake Docker client."""

import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import tomllib
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

sys.dont_write_bytecode = True
SCRIPTS = Path(__file__).resolve().parent
COPIED = ["backend-image-smoke.sh", "docker.sh", "docker-retry.sh"]
RESET = "read tcp 10.0.0.2:4->10.0.0.3:443: read: connection reset by peer"
MISSING = "docker.io/library/rust:0: not found"
DOCKERFILE = """\
FROM rust AS build
RUN cargo build
FROM scratch AS api
ENTRYPOINT ["/app/api"]
FROM scratch AS migrate
ENTRYPOINT ["/app/migrate"]
FROM scratch AS api-smoke
ENTRYPOINT ["/app/api"]
"""
FAKE_DOCKER = """\
#!/bin/sh
echo "$*" >>"$FAKE/calls"
if [ "$1" = buildx ] && [ "$2" = build ]; then
  shift
fi
case "$*" in
  *" --call=outline "*)
    [ -s "$FAKE/registry-failures" ] || exit 0
    head -n 1 "$FAKE/registry-failures" >&2
    tail -n +2 "$FAKE/registry-failures" >"$FAKE/left"
    mv "$FAKE/left" "$FAKE/registry-failures"
    exit 1
    ;;
esac
case $1 in
  image) exit 1 ;;
  pull)
    [ -s "$FAKE/pull-failures" ] || exit 0
    head -n 1 "$FAKE/pull-failures" >&2
    : >"$FAKE/pull-failures"
    exit 1
    ;;
  build)
    for context; do :; done
    rm -rf "$FAKE/context"
    [ "$context" = . ] || cp -R "$context" "$FAKE/context"
    while [ "$#" -gt 0 ]; do
      case $1 in
        --iidfile) echo "id-$stage" >"$2" ;;
        --target) stage=$2 ;;
      esac
      shift
    done
    ;;
  run)
    [ "$2" = --name ] || exit 64
    echo "$3" >>"$FAKE/started"
    image=${3##*-}
    while [ "$#" -gt 0 ]; do
      [ "$1" != --env-file ] || cp "$2" "$FAKE/$image.env"
      shift
    done
    ! grep -q -- -migrate "$FAKE/started" || [ ! -f "$FAKE/migrate-fails" ] || exit 1
    ;;
  exec)
    case "$*" in
      *psql*DROP*) echo dropped >>"$FAKE/dropped" ;;
      *psql*) cat >"$FAKE/sql" ;;
      *"sh -s 9090") cat >"$FAKE/probe"; [ -f "$FAKE/ready" ] ;;
    esac
    ;;
  inspect) if [ -f "$FAKE/stopped" ]; then echo false; else echo true; fi ;;
  logs) echo "log of $2" ;;
  rm) shift; echo "$*" >"$FAKE/removed" ;;
esac
"""


class BackendImageSmokeTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name) / "product"
        self.fake = Path(directory.name) / "fake"
        (self.root / "scripts").mkdir(parents=True)
        (self.root / "backend").mkdir()
        self.fake.mkdir()
        for name in COPIED:
            shutil.copy2(SCRIPTS / name, self.root / "scripts" / name)
        for name in ("baukit.toml", "compose.yaml"):
            shutil.copy2(SCRIPTS.parent / name, self.root / name)
        manifest = (self.root / "baukit.toml").read_text(encoding="utf-8")
        self.write("baukit.toml", manifest.replace('source = "path"', 'source = "tag"'))
        self.write("backend/Dockerfile", DOCKERFILE)
        self.command("docker", FAKE_DOCKER)
        self.command("sleep", "#!/bin/sh\n")
        (self.fake / "ready").touch()

    def write(self, relative: str, text: str) -> None:
        (self.root / relative).write_text(text, encoding="utf-8")

    def command(self, name: str, text: str) -> None:
        path = self.fake / name
        path.write_text(text, encoding="utf-8")
        path.chmod(0o755)

    def recorded(self, name: str) -> str:
        path = self.fake / name
        return path.read_text(encoding="utf-8") if path.exists() else ""

    def smoke(self, extra_env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
        env = {
            **os.environ,
            "PATH": f"{self.fake}{os.pathsep}{os.environ['PATH']}",
            "FAKE": str(self.fake),
        }
        for key in (
            "BAUKIT_BUILDX_BUILDER",
            "BAUKIT_BUILDKIT_CACHE_FROM",
            "BAUKIT_BUILDKIT_CACHE_TO",
        ):
            env.pop(key, None)
        if extra_env:
            env.update(extra_env)
        result = subprocess.run(
            ["sh", "scripts/backend-image-smoke.sh", "test-postgres"],
            cwd=self.root,
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        started = set(self.recorded("started").split())
        self.assertLessEqual(started, set(self.recorded("removed").split()))
        self.assertTrue(self.recorded("dropped"))
        return result

    def backend_runs(self) -> list[str]:
        calls = self.recorded("calls").splitlines()
        return [call for call in calls if call.startswith("run ") and " id-" in call]

    def docker_builds(self, prefix: str) -> tuple[list[str], list[str]]:
        """The calls that only ask the registry for images, and the builds."""
        calls = [c for c in self.recorded("calls").splitlines() if c.startswith(prefix)]
        asks = [call for call in calls if " --call=outline " in call]
        return asks, [call for call in calls if call not in asks]

    def test_a_reset_registry_connection_does_not_fail_the_build(self) -> None:
        self.command("registry-failures", f"{RESET}\n{RESET}\n")
        result = self.smoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        asks, builds = self.docker_builds("build ")
        self.assertEqual((len(asks), len(builds)), (4, 2))

    def test_a_missing_image_fails_at_the_first_try(self) -> None:
        self.command("registry-failures", f"{MISSING}\n")
        result = self.smoke()
        self.assertEqual(result.returncode, 1)
        self.assertIn(MISSING, result.stderr)
        asks, builds = self.docker_builds("build ")
        self.assertEqual((len(asks), len(builds)), (1, 0))

    def test_migrates_then_starts_the_api_image_until_it_is_ready(self) -> None:
        result = self.smoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("the api image answers /readyz; built api migrate", result.stdout)
        migrate, api = self.backend_runs()
        self.assertTrue(migrate.endswith(" id-migrate"), migrate)
        self.assertTrue(api.endswith(" id-api"), api)
        for call in (migrate, api):
            self.assertIn("--network container:test-postgres", call)
            self.assertIn("--read-only", call)
            self.assertIn("--cap-drop ALL", call)

    def test_the_product_settings_reach_the_images(self) -> None:
        self.write("backend/image-smoke.env", "PRODUCT_SETTING=1\n")
        self.assertEqual(self.smoke().returncode, 0)
        for image in ("migrate", "api"):
            self.assertIn("PRODUCT_SETTING=1\n", self.recorded(f"{image}.env"))

    def database_url(self, image: str) -> re.Match[str]:
        url = re.search(
            r"__DATABASE__URL=postgres://(?P<login>\w+):\w+@127\.0\.0\.1:5432/(?P<database>\w+)$",
            self.recorded(f"{image}.env"),
            re.MULTILINE,
        )
        assert url is not None
        return url

    def test_only_the_migrate_image_logs_in_as_the_owner_of_the_database(self) -> None:
        self.assertEqual(self.smoke().returncode, 0)
        migrate, api = self.database_url("migrate"), self.database_url("api")
        self.assertEqual(migrate["database"], api["database"])
        sql = self.recorded("sql")
        self.assertIn(f"CREATE DATABASE {api['database']} OWNER {migrate['login']};", sql)
        self.assertRegex(sql, rf"CREATE ROLE {api['login']} LOGIN .* IN ROLE \w+_app;")
        self.assertNotEqual(migrate["login"], api["login"])

    def test_a_second_database_setting_gets_the_url_of_the_fresh_database(self) -> None:
        self.write("backend/image-smoke.env", "APP_DATABASE__URL=@DATABASE_URL@\n")
        self.assertEqual(self.smoke().returncode, 0)
        for image, login in (("migrate", r"\1"), ("api", r"\1_app")):
            lines = self.recorded(f"{image}.env").splitlines()
            settings = dict(line.split("=", 1) for line in lines)
            second = settings.pop("APP_DATABASE__URL")
            self.assertIn(second, settings.values())
            address, database = second.rsplit("/", 1)
            self.assertRegex(database, r"^image_smoke_\d+_[0-9a-f]{8}$")
            self.assertRegex(
                f"{database} {address}",
                rf"^(\w+) postgres://{login}:\w+@127\.0\.0\.1:5432$",
            )

    def test_sign_in_and_redis_settings_come_from_the_product_only(self) -> None:
        self.assertEqual(self.smoke().returncode, 0)
        for setting in ("__AUTH__", "__RATE_LIMIT__"):
            self.assertNotIn(setting, self.recorded("api.env"))
        self.assertNotIn("-redis", self.recorded("started"))

    def test_redis_starts_when_a_setting_names_it(self) -> None:
        self.write("compose.yaml", "services:\n  redis:\n    image: redis:8\n")
        self.write("backend/image-smoke.env", "APP__CACHE_URL=redis://127.0.0.1:6379/\n")
        result = self.smoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("-redis", self.recorded("started"))

    def test_the_redis_image_is_asked_for_again_unless_it_is_missing(self) -> None:
        self.write("compose.yaml", "services:\n  redis:\n    image: redis:8\n")
        self.write("backend/image-smoke.env", "APP__CACHE_URL=redis://127.0.0.1:6379/\n")
        for failure, status, pulls in ((RESET, 0, 2), (MISSING, 1, 1)):
            with self.subTest(failure):
                for record in ("calls", "started", "removed"):
                    self.command(record, "")
                self.command("pull-failures", f"{failure}\n")
                self.assertEqual(self.smoke().returncode, status)
                self.assertEqual(self.recorded("calls").count("pull --quiet redis:8\n"), pulls)

    def probe(self, status: int) -> int:
        class Answer(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                self.send_response(status if self.path == "/readyz" else 404)
                self.end_headers()

            def log_message(self, format: str, *args: object) -> None:
                pass

        tools = self.fake / "debian"
        tools.mkdir(exist_ok=True)
        bash = tools / "bash"
        if not bash.exists():
            bash.symlink_to(shutil.which("bash") or "")
        with HTTPServer(("127.0.0.1", 0), Answer) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            result = subprocess.run(
                [shutil.which("sh") or "", "-s", str(server.server_port)],
                input=self.recorded("probe"),
                env={"PATH": str(tools)},
                text=True,
                check=False,
            )
            server.shutdown()
        return result.returncode

    def test_the_probe_works_in_a_database_image_without_wget(self) -> None:
        self.assertEqual(self.smoke().returncode, 0)
        self.assertEqual(self.probe(200), 0)
        self.assertNotEqual(self.probe(503), 0)

    def test_builds_share_the_cargo_cache_of_this_checkout_only(self) -> None:
        self.assertEqual(self.smoke().returncode, 0)
        with (self.root / "baukit.toml").open("rb") as source:
            app = tomllib.load(source)["app"]["name"]
        checkout = hashlib.sha256(str(self.root.resolve()).encode()).hexdigest()[:12]
        _, builds = self.docker_builds("build ")
        self.assertEqual(len(builds), 2)
        for build in builds:
            self.assertIn(f"CARGO_TARGET_CACHE_PREFIX={app}-{checkout} ", build)
            self.assertIn("--build-arg BACKEND_CONTEXT=backend ", build)
            self.assertNotIn("BAUKIT_CONTEXT", build)

    def test_a_baukit_checkout_and_the_build_inputs_join_the_context(self) -> None:
        self.write(
            "baukit.toml",
            '[dependencies.baukit]\nsource = "path"\npath = "../baukit"\n'
            '[backend.image]\nbuild_inputs = [{ source = "content", destination = "/content" }]\n',
        )
        for path in ("../baukit/Cargo.toml", "content/nested/input.txt", "limits.json"):
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            self.write(path, path)
        for target in ("../baukit/target", "backend/target"):
            (self.root / target).mkdir()
        result = self.smoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        context = self.fake / "context"
        self.assertEqual(
            {str(p.relative_to(context)) for p in context.rglob("*") if p.is_file()},
            {
                "backend/Dockerfile",
                "baukit/Cargo.toml",
                "content/nested/input.txt",
                "limits.json",
            },
        )
        self.assertIn("--build-arg BAUKIT_CONTEXT=baukit ", self.recorded("calls"))
        self.assertIn("--build-arg BAUKIT_DESTINATION=../baukit ", self.recorded("calls"))
        self.assertFalse(list(context.rglob("target")))

    def test_a_failed_migration_stops_before_the_api(self) -> None:
        (self.fake / "migrate-fails").touch()
        result = self.smoke()
        self.assertEqual(result.returncode, 1)
        self.assertIn("the migrate image failed", result.stderr)
        self.assertEqual(len(self.backend_runs()), 1)

    def test_an_api_that_stops_fails_with_its_log(self) -> None:
        (self.fake / "ready").unlink()
        (self.fake / "stopped").touch()
        result = self.smoke()
        self.assertEqual(result.returncode, 1)
        self.assertIn("stopped before /readyz answered 200", result.stderr)
        self.assertIn("log of ", result.stderr)

    def test_an_api_that_never_becomes_ready_fails(self) -> None:
        (self.fake / "ready").unlink()
        result = self.smoke()
        self.assertEqual(result.returncode, 1)
        self.assertIn("/readyz did not answer 200 in time", result.stderr)

    def test_a_dockerfile_without_a_process_fails_instead_of_passing_empty(self) -> None:
        self.write("backend/Dockerfile", "FROM scratch AS build\n")
        result = self.smoke()
        self.assertEqual(result.returncode, 1)
        self.assertIn("no stage that starts", result.stderr)

    def test_buildkit_cache_uses_buildx_with_scoped_cache(self) -> None:
        result = self.smoke(
            {
                "BAUKIT_BUILDX_BUILDER": "baukit-docker-test",
                "BAUKIT_BUILDKIT_CACHE_FROM": "type=gha,scope=auth-image",
                "BAUKIT_BUILDKIT_CACHE_TO": "type=gha,mode=max,scope=auth-image",
            }
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        asks, builds = self.docker_builds("buildx build ")
        self.assertEqual((len(asks), len(builds)), (2, 2))
        self.assertTrue(all("--builder baukit-docker-test " in call for call in asks + builds))
        self.assertTrue(
            any("--cache-from type=gha,scope=auth-image-api" in call for call in builds)
        )
        self.assertTrue(
            any("--cache-to type=gha,mode=max,scope=auth-image-migrate" in call for call in builds)
        )


if __name__ == "__main__":
    unittest.main()
