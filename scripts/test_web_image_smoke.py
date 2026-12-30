import http.server
import json
import os
import re
import shutil
import signal
import tempfile
import threading
import time
import unittest
from pathlib import Path

from process_runner import run_process, start_process

ROOT = Path(__file__).resolve().parents[1]
SMOKE = ROOT / "templates/web/web/scripts/image-smoke.sh"
DOCKER_RETRY = ROOT / "templates/common/scripts/docker-retry.sh"
DOCKER = """#!/bin/sh
printf '%s\\n' "$*" >>"$SMOKE_DOCKER_LOG"
case "$1 $2" in
  "run --rm") printf "script-src 'self'\\n" ;;
  "run -d")
    while [ "$#" -gt 0 ] && [ "$1" != --env-file ]; do shift; done
    [ "$#" -lt 2 ] || cat "$2" >>"$SMOKE_DOCKER_LOG"
    ;;
  "port "*) printf '%s\\n' "$SMOKE_ADDRESS" ;;
  "ps "*) printf 'running\\n' ;;
esac
"""
HANGING_DOCKER = DOCKER.replace("printf '%s\\n' \"$SMOKE_ADDRESS\"", "exec sleep 60")
FAILING_BUILD = DOCKER.replace(
    'case "$1 $2" in', 'case "$1 $2" in\n  "build "*) rm "$TMPDIR"/*/containers; exit 1 ;;', 1
)
REGISTRY_RESETS_ONCE = DOCKER.replace(
    'case "$1 $2" in',
    """case "$*" in
  *" --call=outline "*)
    [ "$(grep -c -- --call=outline "$SMOKE_DOCKER_LOG")" -gt 1 ] || {
      echo "read tcp 10.0.0.2:4->10.0.0.3:443: read: connection reset by peer" >&2
      exit 1
    } ;;
esac
case "$1 $2" in""",
    1,
)
WAIT_SECONDS = 20
SPEC = "API_URL url required apiUrl\n"
POLICY = "script-src 'self'; connect-src https://api.smoke.example.test; frame-ancestors 'none'"


def handler(asset: str) -> type[http.server.BaseHTTPRequestHandler]:
    """Answers like the web image up to the CSP reports, which it refuses."""

    class Image(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            path = self.path.partition("?")[0]
            body, cache, status = f'<script src="{asset}"></script>', "no-cache", 200
            if path == "/runtime-config.json":
                body = json.dumps({"apiUrl": "https://api.smoke.example.test/v1"})
                cache = "no-store"
            elif path == asset:
                cache = "public, max-age=31536000, immutable"
            elif path.startswith(asset.rpartition("/")[0]):
                status = 404
            self.send_response(status)
            self.send_header("Content-Security-Policy", POLICY)
            self.send_header("Cross-Origin-Opener-Policy", "same-origin")
            self.send_header("Cross-Origin-Resource-Policy", "same-origin")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Referrer-Policy", "no-referrer")
            self.send_header("Cache-Control", cache)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body.encode())

        def log_message(self, *_: object) -> None:
            return

    return Image


def write_product(root: Path, files: list[str], docker: str, spec: str = SPEC) -> dict[str, str]:
    """Returns the environment that puts the fake docker on PATH."""
    for file in files:
        (root / file).parent.mkdir(parents=True, exist_ok=True)
        (root / file).write_text(spec)
    (root / "web/scripts").mkdir(parents=True, exist_ok=True)
    shutil.copy(SMOKE, root / "web/scripts/image-smoke.sh")
    (root / "scripts").mkdir()
    shutil.copy(DOCKER_RETRY, root / "scripts")
    program = root / "bin/docker"
    program.parent.mkdir()
    program.write_text(docker)
    program.chmod(0o755)
    (root / "docker.log").touch()
    return {
        **os.environ,
        "PATH": f"{program.parent}:{os.environ['PATH']}",
        "SMOKE_DOCKER_LOG": str(root / "docker.log"),
        "DOCKER_RETRY_DELAY_SECONDS": "0",
    }


class WebImageSmokeTests(unittest.TestCase):
    def smoke(
        self,
        asset: str,
        files: list[str],
        *arguments: str,
        spec: str = SPEC,
        docker: str = DOCKER,
    ) -> tuple[str, str]:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            environment = write_product(root, files, docker, spec)
            server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler(asset))
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                result = run_process(
                    ["sh", "web/scripts/image-smoke.sh", *arguments],
                    cwd=root,
                    capture_output=True,
                    text=True,
                    env={**environment, "SMOKE_ADDRESS": f"127.0.0.1:{server.server_port}"},
                )
            finally:
                server.shutdown()
                server.server_close()
            calls = (root / "docker.log").read_text()
            return result.stdout + result.stderr, calls.replace(directory, "ROOT")

    def test_a_vite_build_passes_the_route_checks(self) -> None:
        output, docker = self.smoke(
            "/assets/index-1.js",
            ["web/package.json", "web/Dockerfile", "web/nginx/runtime-values.conf"],
        )
        self.assertIn("inline script hash(es) checked", output)
        self.assertIn("build -f ROOT/web/Dockerfile ", docker)

    def test_a_reset_registry_connection_does_not_fail_the_build(self) -> None:
        output, docker = self.smoke(
            "/assets/index-1.js",
            ["web/package.json", "web/Dockerfile", "web/nginx/runtime-values.conf"],
            docker=REGISTRY_RESETS_ONCE,
        )
        self.assertIn("inline script hash(es) checked", output)
        self.assertEqual(docker.count(" --call=outline "), 2)

    def test_an_expo_web_export_passes_the_route_checks(self) -> None:
        output, docker = self.smoke(
            "/_expo/static/js/web/entry-1.js",
            ["mobile/package.json", "mobile/Dockerfile.web", "web/nginx/runtime-values.conf"],
            "mobile",
            "mobile/Dockerfile.web",
            "web/nginx",
        )
        self.assertIn("inline script hash(es) checked", output)
        self.assertIn("build -f ROOT/mobile/Dockerfile.web ", docker)

    def test_a_workos_client_id_gets_a_smoke_value_that_fits_its_pattern(self) -> None:
        spec = SPEC + (
            "WORKOS_CLIENT_ID pattern:client_[A-Za-z0-9]+ required-unless:LOCAL_OIDC_ISSUER"
            " workosClientId\n"
        )
        output, docker = self.smoke(
            "/assets/index-1.js",
            ["web/package.json", "web/Dockerfile", "web/nginx/runtime-values.conf"],
            spec=spec,
        )
        self.assertIn("inline script hash(es) checked", output)
        self.assertRegex(docker, r"BAUKIT_WEB_WORKOS_CLIENT_ID=client_[A-Za-z0-9]+\n")

    def test_a_stopped_run_removes_its_containers_and_image(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            files = ["web/package.json", "web/Dockerfile", "web/nginx/runtime-values.conf"]
            environment = write_product(root, files, HANGING_DOCKER)
            log = root / "docker.log"
            with start_process(
                ["sh", "web/scripts/image-smoke.sh"],
                cwd=root,
                env=environment,
                start_new_session=True,
            ) as process:
                gives_up = time.monotonic() + WAIT_SECONDS
                while "\nport baukit-web-smoke-" not in log.read_text():
                    self.assertLess(time.monotonic(), gives_up, "no container started")
                    time.sleep(0.05)
                os.killpg(process.pid, signal.SIGTERM)
                self.assertEqual(process.wait(WAIT_SECONDS), 143)
            calls = log.read_text()
        started = re.search(r"^run -d --name (\S+) ", calls, re.MULTILINE)
        assert started
        self.assertIn(f"\nrm --force --volumes {started[1]}\n", calls)
        self.assertIn("image rm -f ", calls)

    def test_a_cleanup_without_a_container_list_still_removes_the_image(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            files = ["web/package.json", "web/Dockerfile", "web/nginx/runtime-values.conf"]
            environment = write_product(root, files, FAILING_BUILD)
            temporary = root / "tmp"
            temporary.mkdir()
            result = run_process(
                ["sh", "web/scripts/image-smoke.sh"],
                cwd=root,
                env={**environment, "TMPDIR": str(temporary)},
            )
            self.assertEqual(result.returncode, 1)
            self.assertIn("image rm -f ", (root / "docker.log").read_text())
            self.assertEqual(list(temporary.iterdir()), [])

    def test_a_missing_file_is_named_before_the_build(self) -> None:
        output, docker = self.smoke("/assets/index-1.js", ["mobile/package.json"], "mobile")
        self.assertIn("image smoke: missing mobile/Dockerfile", output)
        self.assertNotIn("build", docker)


if __name__ == "__main__":
    unittest.main()
