import os
import stat
import sys
import tempfile
import unittest
from pathlib import Path

from process_runner import run_process

SCRIPT = Path(__file__).resolve().parent / "with-loopback-network.sh"
OUTSIDE_PROBE = """
import socket, sys, time

started = time.monotonic()
try:
    socket.create_connection((sys.argv[1], 443), timeout=10)
except OSError as error:
    print(f"{time.monotonic() - started:.3f}")
    sys.exit(0)
sys.exit("connected")
"""
LOOKUP_PROBE = """
import socket, sys, time

started = time.monotonic()
try:
    addresses = socket.getaddrinfo(sys.argv[1], 443)
except socket.gaierror:
    print(f"{time.monotonic() - started:.3f}")
    sys.exit(0)
sys.exit(f"the lookup left the namespace: {addresses}")
"""
LOCALHOST_PROBE = """
import socket

with socket.create_server(("::1", 0), family=socket.AF_INET6) as server:
    socket.create_connection(("::1", server.getsockname()[1]), timeout=10).close()
"""
FAILS_AT_ONCE_SECONDS = 2
IP_WITHOUT_VETH = """#!/bin/sh
case "$*" in
  *veth*) echo 'RTNETLINK answers: Operation not supported' >&2; exit 2 ;;
esac
PATH=${PATH#*:} exec ip "$@"
"""
UNSHARE_UNAVAILABLE = "#!/bin/sh\nexit 1\n"


def run(*command, env=None):
    return run_process(
        ["sh", str(SCRIPT), *command],
        capture_output=True,
        text=True,
        check=False,
        env=env,
    )


class WithLoopbackNetworkTest(unittest.TestCase):
    def test_the_default_route_makes_a_browser_count_as_online(self):
        result = run("ip", "route", "show", "default")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("default dev", result.stdout)

    def test_outside_addresses_fail_at_once(self):
        for outside in ("203.0.113.9", "192.0.2.77", "2001:db8::1"):
            with self.subTest(outside=outside):
                result = run(sys.executable, "-c", OUTSIDE_PROBE, outside)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertLess(float(result.stdout), FAILS_AT_ONCE_SECONDS)

    def test_a_name_lookup_asks_no_resolver_of_the_host(self):
        result = run(sys.executable, "-c", LOOKUP_PROBE, "example.com")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertLess(float(result.stdout), FAILS_AT_ONCE_SECONDS)
        if Path("/etc/nsswitch.conf").exists():
            sources = run("grep", "^hosts:", "/etc/nsswitch.conf")
            self.assertEqual(sources.stdout.split(), ["hosts:", "files", "myhostname", "dns"])

    def test_localhost_works_over_ipv6(self):
        result = run(sys.executable, "-c", LOCALHOST_PROBE)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_kernel_without_veth_exits_69_without_running_the_command(self):
        with tempfile.TemporaryDirectory() as directory:
            shim = Path(directory) / "ip"
            shim.write_text(IP_WITHOUT_VETH, encoding="utf-8")
            shim.chmod(0o755)
            marker = Path(directory) / "ran"
            env = {**os.environ, "PATH": f"{directory}:{os.environ['PATH']}"}
            result = run("touch", str(marker), env=env)
            self.assertEqual(result.returncode, 69, result.stderr)
            self.assertIn("cannot create a veth interface", result.stderr)
            self.assertFalse(marker.exists())

    def test_exit_status_and_arguments_pass_through(self):
        result = run("sh", "-c", 'printf "%s|" "$@"; exit 7', "probe", "a b", "c")
        self.assertEqual(result.returncode, 7)
        self.assertEqual(result.stdout, "a b|c|")

    def test_usage_without_a_command(self):
        result = run()
        self.assertEqual(result.returncode, 64)
        self.assertIn("usage:", result.stderr)

    def test_missing_user_namespaces_exit_69_without_running_the_command(self):
        with tempfile.TemporaryDirectory() as directory:
            shim = Path(directory) / "unshare"
            shim.write_text(UNSHARE_UNAVAILABLE)
            shim.chmod(shim.stat().st_mode | stat.S_IXUSR)
            marker = Path(directory) / "ran"
            env = {**os.environ, "PATH": f"{directory}:{os.environ['PATH']}"}
            result = run("touch", str(marker), env=env)
            self.assertEqual(result.returncode, 69, result.stderr)
            self.assertIn("unavailable", result.stderr)
            self.assertFalse(marker.exists())

    def test_prefers_pid_namespace_and_falls_back_when_mount_proc_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            calls = Path(directory) / "unshare-calls"
            shim = Path(directory) / "unshare"
            shim.write_text(
                """#!/bin/sh
echo "$*" >> "__CALLS__"
case "$*" in
  *--mount-proc*)
    [ "${ALLOW_MOUNT_PROC:-0}" = "1" ] || exit 1
    ;;
esac
while [ $# -gt 0 ]; do
  case "$1" in
    --*) shift ;;
    *) break ;;
  esac
done
[ "$1" = true ] && exit 0
exit 0
""".replace("__CALLS__", str(calls)),
                encoding="utf-8",
            )
            shim.chmod(0o755)
            base_env = {**os.environ, "PATH": f"{directory}:{os.environ['PATH']}"}

            result = run("true", env={**base_env, "ALLOW_MOUNT_PROC": "1"})
            self.assertEqual(result.returncode, 0, result.stderr)
            lines = calls.read_text(encoding="utf-8").splitlines()
            self.assertTrue(
                any("--pid --fork --mount-proc --kill-child" in line for line in lines),
                lines,
            )

            calls.unlink()
            fallback = run("true", env={**base_env, "ALLOW_MOUNT_PROC": "0"})
            self.assertEqual(fallback.returncode, 0, fallback.stderr)
            fallback_lines = calls.read_text(encoding="utf-8").splitlines()
            self.assertTrue(any("--mount-proc" in line for line in fallback_lines))
            self.assertTrue(
                any(
                    line.startswith("--user --map-root-user --net --mount sh -c")
                    for line in fallback_lines
                ),
                fallback_lines,
            )


if __name__ == "__main__":
    unittest.main()
