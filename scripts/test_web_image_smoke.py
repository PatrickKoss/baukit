import http.server
import json
import os
import shutil
import tempfile
import threading
import unittest
from pathlib import Path

from process_runner import run_process

SMOKE = Path(__file__).parents[1] / "templates/web/web/scripts/image-smoke.sh"
DOCKER = """#!/bin/sh
printf '%s\\n' "$*" >>"$SMOKE_DOCKER_LOG"
case "$1 $2" in
  "run --rm") printf "script-src 'self'\\n" ;;
  "run -d") printf 'container\\n' ;;
  "port container") printf '%s\\n' "$SMOKE_ADDRESS" ;;
  "ps "*) printf 'container\\n' ;;
esac
"""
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


class WebImageSmokeTests(unittest.TestCase):
    def smoke(self, asset: str, files: list[str], *arguments: str) -> tuple[str, str]:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for file in files:
                (root / file).parent.mkdir(parents=True, exist_ok=True)
                (root / file).write_text("API_URL url required apiUrl\n")
            script = root / "web/scripts/image-smoke.sh"
            script.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(SMOKE, script)
            docker = root / "bin/docker"
            docker.parent.mkdir()
            docker.write_text(DOCKER)
            docker.chmod(0o755)
            log = root / "docker.log"
            log.touch()
            server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler(asset))
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                result = run_process(
                    ["sh", str(script), *arguments],
                    capture_output=True,
                    text=True,
                    env={
                        **os.environ,
                        "PATH": f"{docker.parent}:{os.environ['PATH']}",
                        "SMOKE_ADDRESS": f"127.0.0.1:{server.server_port}",
                        "SMOKE_DOCKER_LOG": str(log),
                    },
                )
            finally:
                server.shutdown()
                server.server_close()
            return result.stdout + result.stderr, log.read_text().replace(directory, "ROOT")

    def test_a_vite_build_passes_the_route_checks(self) -> None:
        output, docker = self.smoke(
            "/assets/index-1.js",
            ["web/package.json", "web/Dockerfile", "web/nginx/runtime-values.conf"],
        )
        self.assertIn("inline script hash(es) checked", output)
        self.assertIn("build -f ROOT/web/Dockerfile ", docker)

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

    def test_a_missing_file_is_named_before_the_build(self) -> None:
        output, docker = self.smoke("/assets/index-1.js", ["mobile/package.json"], "mobile")
        self.assertIn("image smoke: missing mobile/Dockerfile", output)
        self.assertNotIn("build", docker)


if __name__ == "__main__":
    unittest.main()
