import hashlib
import importlib.util
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

SCRIPT = Path(__file__).with_name("redis-ha.sh")
STATEFULSET = Path(__file__).with_name("statefulset.yaml")
PLATFORM = Path(__file__).resolve().parents[1]
ACL_OVERLAY = PLATFORM / "e2e" / "overlay" / "components" / "redis-ha"
ENV_POLICIES = [
    PLATFORM / "kyverno-policies" / "policies" / name
    for name in ("disallow-secrets-in-env.yaml", "require-memory-limit-equals-request.yaml")
]
KUSTOMIZE = shutil.which("kustomize")
KYVERNO = shutil.which("kyverno")
SCRIPTS = Path(__file__).resolve().parents[3] / "scripts"


def load_script_module(name: str):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / f"{name}.py")
    if spec is None or spec.loader is None:
        raise ImportError(name)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


process_runner = load_script_module("process_runner")
fork_stops = load_script_module("fork_stops")
SENTINEL_TILT_MS = 30000
SUFFIX = ".redis-headless.platform-redis.svc.cluster.local"
STUB = textwrap.dedent(
    """\
    #!/bin/sh
    while [ "$#" -gt 0 ]; do
      if [ "$1" = "-h" ]; then host="$2"; fi
      shift
    done
    answer="$STUB_DIR/$host"
    refused="$answer.refused"
    count=$(($(cat "$refused" 2>/dev/null || echo 0) + 1))
    echo "$count" >"$refused"
    [ "$count" -gt "${STUB_REFUSALS:-0}" ] || exit 1
    [ -f "$answer" ] || exit 1
    cat "$answer"
    """
)


def fqdn(ordinal: int) -> str:
    return f"redis-{ordinal}{SUFFIX}"


def sentinel_setting(conf: str, name: str) -> int:
    match = re.search(rf"^sentinel {name} mymaster (\d+)$", conf, re.MULTILINE)
    if match is None:
        raise AssertionError(f"sentinel {name} missing from:\n{conf}")
    return int(match.group(1))


class RedisHaScript:
    def decide(
        self,
        pod: str,
        answers: dict[int, str],
        mode: str = "decide",
        extra_env: dict[str, str] | None = None,
        local_info: str | None = None,
    ) -> subprocess.CompletedProcess[str]:
        with tempfile.TemporaryDirectory() as tmp:
            stub_dir = Path(tmp)
            cli = stub_dir / "redis-cli"
            cli.write_text(STUB)
            cli.chmod(0o755)
            sentinel = stub_dir / "redis-sentinel"
            sentinel.write_text('#!/bin/sh\ncat "$1"\n')
            sentinel.chmod(0o755)
            server = stub_dir / "redis-server"
            server.write_text('#!/bin/sh\nprintf \'arg %s\\n\' "$@"\n[ ! -f "$1" ] || cat "$1"\n')
            server.chmod(0o755)
            for ordinal, answer in answers.items():
                (stub_dir / fqdn(ordinal)).write_text(answer)
            if local_info is not None:
                (stub_dir / "127.0.0.1").write_text(local_info)
            env = {
                **os.environ,
                "PATH": f"{stub_dir}:{os.environ['PATH']}",
                "STUB_DIR": str(stub_dir),
                "POD_NAME": pod,
                "SELF_WAIT_SECONDS": "2",
                "RETRY_SECONDS": "0",
                "NO_ANSWER_ATTEMPTS": "2",
                "LOCAL_WAIT_ATTEMPTS": "1",
                "SENTINEL_CONF": str(stub_dir / "sentinel.conf"),
                "REDIS_ACL_CONF": str(stub_dir / "redis-acl.conf"),
                "REDIS_ACL_FILE": str(stub_dir / "redis-users.acl"),
                "REDIS_ACL_RELOAD_TOKEN": str(stub_dir / "redis-acl-reload.token"),
                **(extra_env or {}),
            }
            return process_runner.run_process(
                ["sh", str(SCRIPT), mode],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )

    def sentinel_conf(self, pod: str) -> str:
        return self.decide(pod, {0: f"{fqdn(0)}\n6379\n"}, mode="sentinel").stdout


class DecideMasterTest(RedisHaScript, unittest.TestCase):
    def assert_decision(self, pod: str, answers: dict[int, str], expected: str) -> None:
        result = self.decide(pod, answers)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), expected)

    def test_redis_0_bootstraps_when_no_sentinel_answers(self) -> None:
        self.assert_decision("redis-0", {}, "self")

    def test_other_pod_follows_redis_0_when_no_sentinel_answers(self) -> None:
        self.assert_decision("redis-2", {}, fqdn(0))

    def test_restarted_redis_0_waits_for_peers_its_network_still_rejects(self) -> None:
        answers = {1: f"{fqdn(1)}\n6379\n", 2: f"{fqdn(1)}\n6379\n"}
        late_network = {"NO_ANSWER_ATTEMPTS": "", "STUB_REFUSALS": "5"}
        result = self.decide("redis-0", answers, extra_env=late_network)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), fqdn(1))

    def test_restarted_old_master_follows_promoted_replica(self) -> None:
        answers = {1: f"{fqdn(1)}\n6379\n", 2: f"{fqdn(1)}\n6379\n"}
        self.assert_decision("redis-0", answers, fqdn(1))

    def test_one_answering_sentinel_is_enough(self) -> None:
        self.assert_decision("redis-0", {2: f"{fqdn(2)}\n6379\n"}, fqdn(2))

    def test_unknown_master_counts_as_no_answer(self) -> None:
        self.assert_decision("redis-0", {1: "\n", 2: "IDONTKNOW\n"}, "self")

    def test_self_reported_master_starts_as_master_only_after_waiting(self) -> None:
        answers = {1: f"{fqdn(0)}\n6379\n", 2: f"{fqdn(0)}\n6379\n"}
        result = self.decide("redis-0", answers)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "self")
        self.assertIn("waiting for Sentinels", result.stderr)

    def default_self_wait_seconds(self) -> int:
        answers = {1: f"{fqdn(0)}\n6379\n", 2: f"{fqdn(0)}\n6379\n"}
        result = self.decide("redis-0", answers, extra_env={"SELF_WAIT_SECONDS": ""})
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stderr.count("waiting for Sentinels")

    def slowest_detection_and_failover_timeout_ms(self) -> tuple[int, int]:
        confs = [self.sentinel_conf(f"redis-{ordinal}") for ordinal in range(3)]
        down_after_ms = max(sentinel_setting(conf, "down-after-milliseconds") for conf in confs)
        return down_after_ms, sentinel_setting(confs[0], "failover-timeout")

    def test_restarted_master_waits_for_three_failover_retries_after_split_votes(self) -> None:
        waited_seconds = self.default_self_wait_seconds()
        down_after_ms, failover_ms = self.slowest_detection_and_failover_timeout_ms()
        retries_after_split_votes_ms = down_after_ms + 3 * 2 * failover_ms
        self.assertGreaterEqual(waited_seconds * 1000, retries_after_split_votes_ms + failover_ms)

    def test_restarted_master_waits_out_a_sentinel_tilt_before_the_split_vote_retry(self) -> None:
        waited_seconds = self.default_self_wait_seconds()
        down_after_ms, failover_ms = self.slowest_detection_and_failover_timeout_ms()
        worst_case_promotion_ms = down_after_ms + SENTINEL_TILT_MS + 3 * failover_ms
        self.assertGreaterEqual(waited_seconds * 1000, worst_case_promotion_ms)

    def test_disagreeing_sentinels_fail_the_start(self) -> None:
        answers = {1: f"{fqdn(1)}\n6379\n", 2: f"{fqdn(2)}\n6379\n"}
        result = self.decide("redis-0", answers)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("disagree", result.stderr)


class SentinelConfigTest(RedisHaScript, unittest.TestCase):
    def test_sentinels_detect_a_dead_master_at_different_times(self) -> None:
        delays = set()
        for ordinal in range(3):
            conf = self.sentinel_conf(f"redis-{ordinal}")
            delays.add(sentinel_setting(conf, "down-after-milliseconds"))
        self.assertEqual(len(delays), 3)
        self.assertGreaterEqual(max(delays) - min(delays), 2 * 1000)

    def test_sentinel_monitors_reported_master_and_announces_hostname(self) -> None:
        result = self.decide("redis-0", {1: f"{fqdn(2)}\n6379\n"}, mode="sentinel")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"sentinel monitor mymaster {fqdn(2)} 6379 2", result.stdout)
        self.assertIn("sentinel announce-hostnames yes", result.stdout)
        self.assertIn("sentinel resolve-hostnames yes", result.stdout)
        self.assertIn(f"sentinel announce-ip {fqdn(0)}", result.stdout)

    def test_sentinel_does_not_wait_when_peers_report_this_pod(self) -> None:
        answers = {1: f"{fqdn(0)}\n6379\n"}
        extra = {"SELF_WAIT_SECONDS": "5000", "RETRY_SECONDS": "5"}
        result = self.decide("redis-0", answers, mode="sentinel", extra_env=extra)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"sentinel monitor mymaster {fqdn(0)} 6379 2", result.stdout)

    def test_sentinel_falls_back_to_redis_0_when_peers_disagree(self) -> None:
        answers = {0: f"{fqdn(0)}\n6379\n", 2: f"{fqdn(2)}\n6379\n"}
        result = self.decide("redis-1", answers, mode="sentinel")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"sentinel monitor mymaster {fqdn(0)} 6379 2", result.stdout)

    def test_sentinel_monitors_the_master_local_redis_replicates(self) -> None:
        info = f"# Replication\r\nrole:slave\r\nmaster_host:{fqdn(1)}\r\nmaster_port:6379\r\n"
        answers = {2: f"{fqdn(2)}\n6379\n"}
        result = self.decide("redis-0", answers, mode="sentinel", local_info=info)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"sentinel monitor mymaster {fqdn(1)} 6379 2", result.stdout)

    def test_sentinel_monitors_this_pod_when_local_redis_is_master(self) -> None:
        info = "# Replication\r\nrole:master\r\nconnected_slaves:0\r\n"
        result = self.decide("redis-0", {}, mode="sentinel", local_info=info)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"sentinel monitor mymaster {fqdn(0)} 6379 2", result.stdout)


class AclConfigTest(RedisHaScript, unittest.TestCase):
    def acl_env(self, acl_dir: Path) -> dict[str, str]:
        (acl_dir / "replication-password").write_text("replication-secret")
        (acl_dir / "sentinel-password").write_text("sentinel-secret")
        return {"REDIS_ACL_DIR": str(acl_dir)}

    def test_server_without_acl_dir_starts_without_config_file(self) -> None:
        result = self.decide("redis-0", {}, mode="server")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("aclfile", result.stdout)
        self.assertIn("arg --save", result.stdout.splitlines()[0])

    def test_server_with_acl_dir_loads_acl_and_replication_credentials(self) -> None:
        with tempfile.TemporaryDirectory() as acl:
            (Path(acl) / "users.acl").write_text("user default on nopass -@all +ping\n")
            result = self.decide("redis-2", {}, mode="server", extra_env=self.acl_env(Path(acl)))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertRegex(result.stdout, r"(?m)^aclfile \S+/redis-users\.acl$")
            self.assertIn("masteruser replication", result.stdout)
            self.assertIn("masterauth replication-secret", result.stdout)
            self.assertNotIn("arg replication-secret", result.stdout)
            self.assertIn(f"arg {fqdn(0)}", result.stdout)

    def test_sentinel_without_acl_dir_has_no_auth(self) -> None:
        result = self.decide("redis-0", {1: f"{fqdn(1)}\n6379\n"}, mode="sentinel")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("auth-", result.stdout)

    def test_sentinel_with_acl_dir_authenticates_as_sentinel_user(self) -> None:
        with tempfile.TemporaryDirectory() as acl:
            env = self.acl_env(Path(acl))
            answers = {1: f"{fqdn(1)}\n6379\n"}
            result = self.decide("redis-0", answers, mode="sentinel", extra_env=env)
            self.assertEqual(result.returncode, 0, result.stderr)
            lines = result.stdout.splitlines()
            monitor = lines.index(f"sentinel monitor mymaster {fqdn(1)} 6379 2")
            self.assertGreater(lines.index("sentinel auth-user mymaster sentinel"), monitor)
            self.assertIn("sentinel auth-pass mymaster sentinel-secret", lines)


RELOAD_STUB = textwrap.dedent(
    """\
    #!/bin/sh
    call=$(($(cat "$STUB_DIR/calls" 2>/dev/null || echo 0) + 1))
    echo "$call" >"$STUB_DIR/calls"
    printf 'auth=%s args=%s\\n' "${REDISCLI_AUTH:-}" "$*" >>"$STUB_DIR/cli.log"
    cp "$REDIS_ACL_FILE" "$STUB_DIR/loaded.$call"
    [ ! -f "$STUB_DIR/change.$call" ] || cat "$STUB_DIR/change.$call" >>"$REDIS_ACL_DIR/users.acl"
    [ ! -f "$STUB_DIR/renew.$call" ] || echo renewed >>"$REDIS_TLS_DIR/tls.crt"
    reply="$STUB_DIR/reply.$call"
    [ -f "$reply" ] || reply="$STUB_DIR/reply"
    cat "$reply"
    """
)
TOKEN = "a" * 64
REJECTED = (
    "ERR ACL_FILE:2: Error in applying operation 'tenant-secret': Syntax error. "
    "WARNING: ACL errors detected, no change to the previously active ACL rules was performed\n"
)


class ReloadScript(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.stub_dir = Path(tmp.name)
        self.acl_dir = self.stub_dir / "acl"
        self.acl_dir.mkdir()
        (self.acl_dir / "users.acl").write_text("user default on nopass -@all +ping")
        cli = self.stub_dir / "redis-cli"
        cli.write_text(RELOAD_STUB)
        cli.chmod(0o755)
        self.acl_file = self.stub_dir / "redis-users.acl"
        self.token = self.stub_dir / "redis-acl-reload.token"
        self.token.write_text(TOKEN)
        (self.stub_dir / "reply").write_text("OK\n")
        self.rejected = REJECTED.replace("ACL_FILE", str(self.acl_file))
        self.extra_env: dict[str, str] = {}

    def reload(self, polls: int, retry_seconds: int = 3600) -> subprocess.CompletedProcess[str]:
        env = {
            **os.environ,
            "PATH": f"{self.stub_dir}:{os.environ['PATH']}",
            "STUB_DIR": str(self.stub_dir),
            "POD_NAME": "redis-1",
            "REDIS_ACL_DIR": str(self.acl_dir),
            "REDIS_ACL_FILE": str(self.acl_file),
            "REDIS_ACL_RELOAD_TOKEN": str(self.token),
            "ACL_POLL_SECONDS": "0",
            "ACL_RETRY_SECONDS": str(retry_seconds),
            "ACL_POLL_LIMIT": str(polls),
            **self.extra_env,
        }
        return process_runner.run_process(
            ["sh", str(SCRIPT), "acl-reload"],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )

    def calls(self) -> list[str]:
        log = self.stub_dir / "cli.log"
        return log.read_text().splitlines() if log.exists() else []


class AclReloadTest(ReloadScript):
    def test_unchanged_file_is_loaded_once_as_the_reload_user(self) -> None:
        result = self.reload(polls=3)
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.calls()
        self.assertEqual(len(calls), 1, calls)
        self.assertTrue(calls[0].startswith(f"auth={TOKEN} "), calls[0])
        self.assertIn("--user baukit-acl-reload ACL LOAD", calls[0])
        self.assertNotIn(TOKEN, calls[0].split(" args=", 1)[1])
        self.assertIn("loaded users.acl sha256", result.stderr)

    def test_loaded_file_is_the_secret_plus_a_reload_user_limited_to_acl_load(self) -> None:
        self.reload(polls=1)
        digest = hashlib.sha256(TOKEN.encode()).hexdigest()
        self.assertEqual(
            (self.stub_dir / "loaded.1").read_text().splitlines(),
            [
                "user default on nopass -@all +ping",
                f"user baukit-acl-reload on #{digest} resetkeys resetchannels -@all +acl|load",
            ],
        )
        self.assertEqual(self.acl_file.stat().st_mode & 0o777, 0o600)

    def test_rejected_file_is_logged_without_the_quoted_token_and_retried_later(self) -> None:
        (self.stub_dir / "reply").write_text(self.rejected)
        result = self.reload(polls=3)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(self.calls()), 1)
        self.assertIn("Redis keeps the previous users: ERR users.acl:2:", result.stderr)
        self.assertNotIn("tenant-secret", result.stderr)
        self.assertNotIn("WARNING", result.stderr)

    def test_rejected_file_is_retried_after_the_retry_interval(self) -> None:
        (self.stub_dir / "reply").write_text(self.rejected)
        self.reload(polls=3, retry_seconds=0)
        self.assertEqual(len(self.calls()), 3)

    def test_changed_file_after_a_rejection_is_loaded_at_once(self) -> None:
        (self.stub_dir / "reply.1").write_text(self.rejected)
        (self.stub_dir / "change.1").write_text("\nuser tenant-b on >b -@all +get\n")
        result = self.reload(polls=3)
        self.assertEqual(len(self.calls()), 2, result.stderr)
        self.assertIn("user tenant-b on >b -@all +get", (self.stub_dir / "loaded.2").read_text())

    def test_waits_quietly_until_redis_creates_the_token(self) -> None:
        self.token.unlink()
        result = self.reload(polls=3)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.calls(), [])
        self.assertEqual(result.stderr.count("retrying"), 1, result.stderr)

    def test_unreachable_redis_is_retried_on_every_poll(self) -> None:
        (self.stub_dir / "reply").write_text("Could not connect to Redis at 127.0.0.1:6379\n")
        result = self.reload(polls=3)
        self.assertEqual(len(self.calls()), 3)
        self.assertEqual(result.stderr.count("retrying"), 1, result.stderr)


def write_tls_files(directory: Path, content: str) -> None:
    directory.mkdir(exist_ok=True)
    for name in ("tls.crt", "tls.key", "ca.crt"):
        (directory / name).write_text(f"{name} {content}")


PEER_STUB = textwrap.dedent(
    """\
    #!/bin/sh
    printf '%s\\n' "$*" >>"$STUB_DIR/cli.log"
    exit 1
    """
)


class TlsConfigTest(RedisHaScript, unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tls_dir = Path(tmp.name) / "tls"
        write_tls_files(self.tls_dir, "v1")
        self.socket = str(self.tls_dir / "redis.sock")
        self.env = {
            "REDIS_TLS_DIR": str(self.tls_dir),
            "REDIS_SOCKET": self.socket,
            "SENTINEL_SOCKET": str(self.tls_dir / "sentinel.sock"),
            "TLS_POLL_SECONDS": "0.1",
        }

    def server_args(self, extra_env: dict[str, str]) -> list[str]:
        result = self.decide("redis-1", {}, mode="server", extra_env=extra_env)
        self.assertEqual(result.returncode, 0, result.stderr)
        return re.findall(r"(?m)^arg (.*)$", result.stdout)

    def test_server_replaces_the_plain_port_and_maps_the_client_cn_to_the_acl_user(self) -> None:
        args = self.server_args(self.env)
        for option, value in {
            "--port": "0",
            "--tls-port": "6379",
            "--tls-cert-file": f"{self.tls_dir}/tls.crt",
            "--tls-key-file": f"{self.tls_dir}/tls.key",
            "--tls-ca-cert-file": f"{self.tls_dir}/ca.crt",
            "--tls-auth-clients": "optional",
            "--tls-auth-clients-user": "CN",
            "--tls-replication": "yes",
            "--unixsocket": self.socket,
        }.items():
            self.assertEqual(args[args.index(option) + 1], value)

    def test_server_without_a_certificate_stays_on_plain_tcp(self) -> None:
        args = self.server_args({})
        self.assertEqual([arg for arg in args if "tls" in arg or arg == "--port"], [])

    def test_sentinel_serves_tls_and_reaches_redis_over_tls(self) -> None:
        result = self.decide(
            "redis-0", {1: f"{fqdn(1)}\n6379\n"}, mode="sentinel", extra_env=self.env
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        lines = result.stdout.splitlines()
        for line in (
            "port 0",
            "tls-port 26379",
            f"unixsocket {self.tls_dir}/sentinel.sock",
            f"tls-ca-cert-file {self.tls_dir}/ca.crt",
            "tls-auth-clients optional",
            "tls-replication yes",
            f"sentinel monitor mymaster {fqdn(1)} 6379 2",
        ):
            self.assertIn(line, lines)

    def test_peer_sentinels_are_asked_over_tls_and_local_redis_over_its_socket(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            stubs = Path(tmp)
            (stubs / "redis-cli").write_text(PEER_STUB)
            (stubs / "redis-sentinel").write_text("#!/bin/sh\n")
            for stub in stubs.iterdir():
                stub.chmod(0o755)
            env = {
                **os.environ,
                **self.env,
                "PATH": f"{stubs}:{os.environ['PATH']}",
                "STUB_DIR": str(stubs),
                "POD_NAME": "redis-1",
                "RETRY_SECONDS": "0",
                "LOCAL_WAIT_ATTEMPTS": "1",
                "SENTINEL_CONF": str(stubs / "sentinel.conf"),
            }
            result = process_runner.run_process(
                ["sh", str(SCRIPT), "sentinel"],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            local, *peers = (stubs / "cli.log").read_text().splitlines()
        self.assertTrue(local.startswith(f"-s {self.socket} "), local)
        self.assertEqual(len(peers), 2)
        for peer in peers:
            self.assertIn(f"-p 26379 --raw --tls --cacert {self.tls_dir}/ca.crt", peer)


class TlsReloadTest(ReloadScript):
    def setUp(self) -> None:
        super().setUp()
        self.tls_dir = self.stub_dir / "tls"
        write_tls_files(self.tls_dir, "v1")
        self.socket = str(self.stub_dir / "redis.sock")
        self.accepted = self.stub_dir / "accepted"
        self.extra_env = {
            "REDIS_TLS_DIR": str(self.tls_dir),
            "REDIS_SOCKET": self.socket,
            "REDIS_TLS_ACCEPTED_FILE": str(self.accepted),
        }

    def config_sets(self) -> list[str]:
        return [call for call in self.calls() if "CONFIG SET" in call]

    def test_certificate_is_reread_in_one_config_set_over_the_socket(self) -> None:
        result = self.reload(polls=3)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(self.config_sets()), 1, self.calls())
        call = self.config_sets()[0]
        self.assertTrue(call.startswith(f"auth={TOKEN} args=-s {self.socket} "), call)
        self.assertTrue(
            call.endswith(
                f"--user baukit-acl-reload CONFIG SET tls-cert-file {self.tls_dir}/tls.crt "
                f"tls-key-file {self.tls_dir}/tls.key tls-ca-cert-file {self.tls_dir}/ca.crt"
            ),
            call,
        )
        self.assertIn("loaded the server certificate", result.stderr)

    def test_files_swapped_during_the_load_count_only_after_the_next_one(self) -> None:
        (self.stub_dir / "renew.2").touch()
        result = self.reload(polls=4)
        self.assertEqual(len(self.config_sets()), 2, result.stderr)
        self.assertEqual(result.stderr.count("loaded the server certificate"), 1, result.stderr)
        files = b"".join(
            (self.tls_dir / name).read_bytes() for name in ("tls.crt", "tls.key", "ca.crt")
        )
        self.assertEqual(self.accepted.read_text().strip(), hashlib.sha256(files).hexdigest())

    def test_rejected_certificate_is_logged_once_and_retried_on_every_poll(self) -> None:
        (self.stub_dir / "reply.2").write_text("ERR Unable to update TLS configuration\n")
        (self.stub_dir / "reply.3").write_text("ERR Unable to update TLS configuration\n")
        result = self.reload(polls=5)
        self.assertEqual(len(self.config_sets()), 3, self.calls())
        self.assertEqual(result.stderr.count("server certificate not loaded"), 1, result.stderr)
        self.assertEqual(result.stderr.count("loaded the server certificate"), 1, result.stderr)

    def test_reload_user_may_also_set_config(self) -> None:
        self.reload(polls=1)
        last = (self.stub_dir / "loaded.1").read_text().splitlines()[-1]
        self.assertTrue(last.endswith(" resetchannels -@all +acl|load +config|set"), last)


SENTINEL_STUB = textwrap.dedent(
    """\
    #!/bin/sh
    echo "start $(cat "$REDIS_TLS_DIR/tls.crt")" >>"$STUB_DIR/sentinel.log"
    echo "sentinel known-sentinel" >>"$1"
    trap 'echo stop >>"$STUB_DIR/sentinel.log"; exit 7' TERM
    i=0
    while [ ! -f "$STUB_DIR/crash" ] && [ "$i" -lt 300 ]; do sleep 0.1; i=$((i + 1)); done
    exit 9
    """
)
LOCAL_REDIS_STUB = textwrap.dedent(
    """\
    #!/bin/sh
    case "$*" in
      *"ACL LOAD"*) echo OK ;;
      *"CONFIG SET"*)
        files="$(cat "$REDIS_TLS_DIR/tls.key")"
        answer=OK
        case "$files" in *broken*) answer="ERR Unable to update TLS configuration" ;; esac
        [ ! -f "$STUB_DIR/redis-down" ] || answer="Could not connect to Redis"
        echo "$answer"
        echo "$files: $answer" >>"$STUB_DIR/config-set.log"
        ;;
      *) exit 1 ;;
    esac
    """
)
BROKEN_ANSWER = "tls.key broken: ERR Unable to update TLS configuration"
WAIT_SECONDS = 20
SEVERAL_POLLS = 8
FORKS_UNTIL_SENTINEL_IS_POLLED = 40


class SentinelCertificateTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.stub_dir = Path(tmp.name)
        self.tls_dir = self.stub_dir / "tls"
        self.mount("v1")
        self.conf = self.stub_dir / "sentinel.conf"
        (self.stub_dir / "users.acl").write_text("user default on nopass -@all +ping\n")
        (self.stub_dir / "token").write_text(TOKEN)
        for name, body in {
            "redis-cli": LOCAL_REDIS_STUB,
            "redis-sentinel": SENTINEL_STUB,
        }.items():
            (self.stub_dir / name).write_text(body)
            (self.stub_dir / name).chmod(0o755)

    def mount(self, content: str) -> None:
        """Swaps all three files at once, as the kubelet does."""
        write_tls_files(self.stub_dir / content, content)
        staged = self.stub_dir / "staged"
        staged.symlink_to(content)
        staged.replace(self.tls_dir)

    def environment(self, extra_env: dict[str, str]) -> dict[str, str]:
        return {
            **os.environ,
            "PATH": f"{self.stub_dir}:{os.environ['PATH']}",
            "STUB_DIR": str(self.stub_dir),
            "POD_NAME": "redis-1",
            "REDIS_TLS_DIR": str(self.tls_dir),
            "REDIS_TLS_ACCEPTED_FILE": str(self.stub_dir / "accepted"),
            **extra_env,
        }

    def start(self, mode: str, extra_env: dict[str, str]) -> subprocess.Popen[bytes]:
        script = process_runner.start_process(
            ["sh", str(SCRIPT), mode],
            env=self.environment(extra_env),
            stderr=subprocess.DEVNULL,
        )
        self.addCleanup(self.stop, script)
        return script

    def sentinel_settings(self, conf: Path) -> dict[str, str]:
        return {
            "SENTINEL_CONF": str(conf),
            "RETRY_SECONDS": "0",
            "LOCAL_WAIT_ATTEMPTS": "1",
            "TLS_POLL_SECONDS": "0.1",
        }

    def start_sentinel(self, restart_step_seconds: int = 0) -> subprocess.Popen[bytes]:
        script = self.start(
            "sentinel",
            {
                **self.sentinel_settings(self.conf),
                "SENTINEL_RESTART_STEP_SECONDS": str(restart_step_seconds),
            },
        )
        self.wait_for_log(["start tls.crt v1"])
        return script

    def start_sidecar(self) -> subprocess.Popen[bytes]:
        return self.start(
            "acl-reload",
            {
                "REDIS_ACL_DIR": str(self.stub_dir),
                "REDIS_ACL_FILE": str(self.stub_dir / "loaded.acl"),
                "REDIS_ACL_RELOAD_TOKEN": str(self.stub_dir / "token"),
                "ACL_POLL_SECONDS": "0.1",
            },
        )

    def stop(self, script: subprocess.Popen[bytes]) -> None:
        script.terminate()
        script.wait(WAIT_SECONDS)

    def lines(self, name: str) -> list[str]:
        log = self.stub_dir / name
        return log.read_text().splitlines() if log.exists() else []

    def wait_for_log(self, expected: list[str]) -> None:
        deadline = time.monotonic() + WAIT_SECONDS
        while time.monotonic() < deadline and self.lines("sentinel.log") != expected:
            time.sleep(0.05)
        self.assertEqual(self.lines("sentinel.log"), expected)

    def wait_for_answers(self, answer: str, count: int = 1) -> None:
        seen = self.lines("config-set.log").count(answer)
        deadline = time.monotonic() + WAIT_SECONDS
        while time.monotonic() < deadline:
            if self.lines("config-set.log").count(answer) >= seen + count:
                return
            time.sleep(0.05)
        self.fail(f"{answer!r} not seen {count} times: {self.lines('config-set.log')}")

    def assert_stays(self, expected: list[str], seconds: float = 1) -> None:
        time.sleep(seconds)
        self.assertEqual(self.lines("sentinel.log"), expected)

    def test_new_certificate_restarts_sentinel_on_the_config_it_rewrote(self) -> None:
        script = self.start_sentinel()
        self.start_sidecar()
        self.mount("v2")
        self.wait_for_log(["start tls.crt v1", "stop", "start tls.crt v2"])
        conf = self.conf.read_text()
        self.assertEqual(conf.count("sentinel known-sentinel"), 2, conf)
        self.assertIsNone(script.poll())

    def test_rejected_files_leave_sentinel_running_until_a_good_secret_restarts_it_once(
        self,
    ) -> None:
        self.start_sentinel()
        self.start_sidecar()
        self.mount("broken")
        self.wait_for_answers(BROKEN_ANSWER, SEVERAL_POLLS)
        self.assertEqual(self.lines("sentinel.log"), ["start tls.crt v1"])
        self.mount("v2")
        restarted = ["start tls.crt v1", "stop", "start tls.crt v2"]
        self.wait_for_log(restarted)
        self.assert_stays(restarted)

    def test_sentinel_waits_while_no_sidecar_has_reported_the_files(self) -> None:
        self.start_sentinel()
        self.mount("v2")
        self.assert_stays(["start tls.crt v1"])
        self.start_sidecar()
        self.wait_for_log(["start tls.crt v1", "stop", "start tls.crt v2"])

    def test_restarted_sidecar_does_not_report_rejected_files(self) -> None:
        self.start_sentinel()
        self.stop(self.start_sidecar_that_loaded("v1"))
        self.mount("broken")
        self.start_sidecar()
        self.wait_for_answers(BROKEN_ANSWER, SEVERAL_POLLS)
        self.assertEqual(self.lines("sentinel.log"), ["start tls.crt v1"])
        self.mount("v2")
        self.wait_for_log(["start tls.crt v1", "stop", "start tls.crt v2"])

    def start_sidecar_that_loaded(self, content: str) -> subprocess.Popen[bytes]:
        sidecar = self.start_sidecar()
        self.wait_for_answers(f"tls.key {content}: OK")
        return sidecar

    def test_sentinel_waits_while_redis_restarts(self) -> None:
        self.start_sentinel()
        self.start_sidecar_that_loaded("v1")
        down = self.stub_dir / "redis-down"
        down.touch()
        self.mount("v2")
        self.wait_for_answers("tls.key v2: Could not connect to Redis", SEVERAL_POLLS)
        self.assertEqual(self.lines("sentinel.log"), ["start tls.crt v1"])
        down.unlink()
        self.wait_for_log(["start tls.crt v1", "stop", "start tls.crt v2"])

    def test_files_that_break_during_the_pause_of_the_ordinal_cancel_the_restart(self) -> None:
        pause_seconds = 3
        self.start_sentinel(restart_step_seconds=pause_seconds)
        self.start_sidecar_that_loaded("v1")
        self.mount("v2")
        self.wait_for_answers("tls.key v2: OK")
        time.sleep(0.5)
        self.mount("broken")
        self.assert_stays(["start tls.crt v1"], pause_seconds + 1)
        self.mount("v3")
        self.wait_for_log(["start tls.crt v1", "stop", "start tls.crt v3"])

    def test_termination_reaches_sentinel(self) -> None:
        script = self.start_sentinel()
        script.send_signal(signal.SIGTERM)
        self.assertEqual(script.wait(WAIT_SECONDS), 7)
        self.wait_for_log(["start tls.crt v1", "stop"])

    def ends_when_stopped_at(self, library: Path, stop: fork_stops.ForkStop) -> bool:
        conf = self.stub_dir / f"{stop.fork}-{stop.sender}.conf"
        script = process_runner.start_process(
            fork_stops.preloaded(
                library, Path(f"{conf}.forks"), stop, ["sh", str(SCRIPT), "sentinel"]
            ),
            env=self.environment(self.sentinel_settings(conf)),
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        try:
            script.wait(WAIT_SECONDS)
        except subprocess.TimeoutExpired:
            return False
        finally:
            fork_stops.end_session(script)
        return True

    @fork_stops.needs_a_preloaded_library
    def test_termination_right_after_any_fork_ends_the_script(self) -> None:
        library = fork_stops.build_library(self.stub_dir)
        stops = [
            fork_stops.ForkStop(fork, sender, only_the_script=True)
            for fork in range(1, FORKS_UNTIL_SENTINEL_IS_POLLED + 1)
            for sender in ("child", "parent")
        ]
        with ThreadPoolExecutor(fork_stops.PARALLEL_RUNS) as pool:
            ends = list(pool.map(lambda stop: self.ends_when_stopped_at(library, stop), stops))
        self.assertEqual([stop for stop, ended in zip(stops, ends, strict=True) if not ended], [])

    def test_a_sentinel_that_dies_ends_the_container(self) -> None:
        script = self.start_sentinel()
        (self.stub_dir / "crash").touch()
        self.assertEqual(script.wait(WAIT_SECONDS), 9)


class ExporterPasswordTest(unittest.TestCase):
    def write(self, password: str) -> tuple[subprocess.CompletedProcess[str], Path]:
        scratch = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, scratch)
        (scratch / "monitor-password").write_text(password)
        output = scratch / "passwords.json"
        env = {
            **os.environ,
            "POD_NAME": "redis-0",
            "REDIS_ACL_DIR": str(scratch),
            "REDIS_EXPORTER_PASSWORD_FILE": str(output),
        }
        result = process_runner.run_process(
            ["sh", str(SCRIPT), "exporter-password"],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        return result, output

    def test_password_file_maps_the_monitor_uri_to_the_password(self) -> None:
        result, output = self.write('mon"itor\\secret\n')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            json.loads(output.read_text()),
            {"redis://monitor@127.0.0.1:6379": 'mon"itor\\secret'},
        )
        self.assertEqual(output.stat().st_mode & 0o777, 0o600)

    def test_control_character_fails_without_writing_the_file(self) -> None:
        result, output = self.write("se\tcret")
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("cret", result.stderr)
        self.assertFalse(output.exists())


@unittest.skipUnless(KUSTOMIZE and KYVERNO, "kustomize or kyverno is not installed")
class AclComponentPolicyTest(unittest.TestCase):
    def test_composed_statefulset_passes_the_secret_and_memory_policies(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            rendered = Path(scratch) / "rendered.yaml"
            build = process_runner.run_process(
                [str(KUSTOMIZE), "build", str(ACL_OVERLAY)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(build.returncode, 0, build.stderr)
            rendered.write_text(build.stdout)
            applied = process_runner.run_process(
                [str(KYVERNO), "apply", *map(str, ENV_POLICIES), "--resource", str(rendered)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertRegex(applied.stdout, r"pass: [1-9]")
            self.assertRegex(applied.stdout, r"fail: 0,", applied.stdout)
            self.assertRegex(applied.stdout, r"error: 0,", applied.stdout)


class AclComponentTests(unittest.TestCase):
    def test_secret_is_mounted_as_a_directory_so_the_kubelet_updates_it(self) -> None:
        component = STATEFULSET.parents[1] / "components" / "redis-ha-acl" / "statefulset-acl.yaml"
        text = component.read_text()
        self.assertNotIn("subPath", text)
        self.assertIn("- acl-reload\n", text)


class SentinelConfigVolumeTests(unittest.TestCase):
    def test_sentinel_config_lives_in_memory(self) -> None:
        # Sentinel fsyncs its config on every vote before the vote request leaves the event loop.
        volume = "- name: sentinel-config\n          emptyDir:\n            medium: Memory\n"
        self.assertIn(volume, STATEFULSET.read_text())


if __name__ == "__main__":
    unittest.main()
