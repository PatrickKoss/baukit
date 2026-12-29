import base64
import importlib.util
import io
import json
import os
import re
import shutil
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse

import yaml

E2E = Path(__file__).resolve().parent
REPO = E2E.parent.parent.parent
SCRIPT = E2E / "trace-fixture.sh"
HTTP_PORT = 80
SPEC = importlib.util.spec_from_file_location("trace_workload", E2E / "trace_workload.py")
assert SPEC is not None and SPEC.loader is not None
trace_workload = importlib.util.module_from_spec(SPEC)
sys.modules["trace_workload"] = trace_workload  # dataclasses looks its module up here
SPEC.loader.exec_module(trace_workload)
RUNNER_SPEC = importlib.util.spec_from_file_location(
    "process_runner", REPO / "scripts/process_runner.py"
)
assert RUNNER_SPEC is not None and RUNNER_SPEC.loader is not None
process_runner = importlib.util.module_from_spec(RUNNER_SPEC)
RUNNER_SPEC.loader.exec_module(process_runner)


def clean_env(**extra):
    env = {
        key: value
        for key, value in os.environ.items()
        if not key.startswith(("BAUKIT_", "TLA2TOOLS"))
    }
    env.update(extra)
    return env


def run_script(*args, stdin=None, env=None):
    return process_runner.run_process(
        ["bash", str(SCRIPT), *args],
        input=stdin,
        env=env or clean_env(),
        capture_output=True,
        text=True,
        check=False,
    )


class FakeApi(BaseHTTPRequestHandler):
    """An item store with one revision per write; `fail_creates` and `resync_once` inject faults."""

    items: dict = {}
    log: list = []
    revision = 0
    fail_creates = 0
    resync_once = False

    def log_message(self, *_args):
        return

    def reply(self, status, body=None):
        data = json.dumps(body).encode() if body is not None else b""
        self.send_response(status)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def body(self):
        return json.loads(self.rfile.read(int(self.headers["content-length"])))

    def write(self, item_id):
        cls = type(self)
        cls.revision += 1
        cls.log.append((cls.revision, item_id))

    def do_POST(self):
        cls = type(self)
        if cls.fail_creates:
            cls.fail_creates -= 1
            self.reply(503)
            return
        item_id = f"item-{len(cls.log) + 1}"
        cls.items[item_id] = self.body()["name"]
        self.write(item_id)
        self.reply(201, {"id": item_id})

    def do_PUT(self):
        item_id = self.path.rsplit("/", 1)[1]
        type(self).items[item_id] = self.body()["name"]
        self.write(item_id)
        self.reply(200, {"id": item_id})

    def do_DELETE(self):
        item_id = self.path.rsplit("/", 1)[1]
        type(self).items.pop(item_id, None)
        self.write(item_id)
        self.reply(204)

    def do_GET(self):
        cls = type(self)
        query = parse_qs(urlparse(self.path).query)
        if cls.resync_once and query["afterRevision"] != ["0"]:
            cls.resync_once = False
            self.reply(409, {"code": "resync_required"})
            return
        after = int(query["afterRevision"][0])
        limit = int(query["limit"][0])
        newer = [entry for entry in cls.log if entry[0] > after]
        page = newer[:limit]
        next_revision = page[-1][0] if page else after
        self.reply(
            200,
            {
                "changes": [{"id": item_id} for _, item_id in page],
                "nextRevision": next_revision,
                "more": len(newer) > limit,
            },
        )


class TruncatingApi(FakeApi):
    """Closes the connection in the middle of the body, as a killed pod does."""

    def do_POST(self):
        self.send_response(201)
        self.send_header("content-length", "100")
        self.end_headers()
        self.wfile.write(b"{")
        self.close_connection = True


class WorkloadTests(unittest.TestCase):
    def setUp(self):
        FakeApi.items, FakeApi.log, FakeApi.revision = {}, [], 0
        FakeApi.fail_creates, FakeApi.resync_once = 0, False
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), FakeApi)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)

    def workload(self):
        url = f"http://127.0.0.1:{self.server.server_port}"
        return trace_workload.Workload(url, trace_workload.Device("device-1"))

    def run_rounds(self, workload, rounds):
        stop = self.tmp / "stop"
        out = io.StringIO()

        class StopAfter(io.StringIO):
            def write(self, text):
                out.write(text)
                if out.getvalue().count("\n") >= rounds:
                    stop.touch()
                return len(text)

        trace_workload.run(workload, stop, 0, StopAfter())
        return out.getvalue().splitlines()

    def test_rounds_create_rename_delete_and_catch_up(self):
        workload = self.workload()
        lines = self.run_rounds(workload, 6)
        self.assertEqual(
            [line.split()[:2] for line in lines[:6]], [["ok", str(n)] for n in range(1, 7)]
        )
        self.assertEqual(lines[-1], "stopped")
        self.assertEqual(workload.device.revision, FakeApi.revision)
        self.assertEqual(workload.device.applied, len(FakeApi.log))
        self.assertIn("renamed in round 4", FakeApi.items.values())
        self.assertEqual(len(FakeApi.items), 5)  # six created, round 5 deleted one

    def test_a_failed_request_prints_a_fail_line_and_the_next_round_goes_on(self):
        FakeApi.fail_creates = 1
        lines = self.run_rounds(self.workload(), 2)
        self.assertEqual(lines[0], "fail 1: POST /items: HTTP 503")
        self.assertTrue(lines[1].startswith("ok 2 "))

    def test_a_truncated_response_fails_the_round(self):
        self.server.RequestHandlerClass = TruncatingApi
        lines = self.run_rounds(self.workload(), 1)
        self.assertRegex(lines[0], r"^fail 1: POST /items: IncompleteRead")

    def test_an_unreachable_api_fails_the_round(self):
        workload = trace_workload.Workload("http://127.0.0.1:1", trace_workload.Device("device-1"))
        lines = self.run_rounds(workload, 1)
        self.assertRegex(lines[0], r"^fail 1: POST /items: ")

    def test_resync_required_restarts_the_pull_at_revision_zero(self):
        workload = self.workload()
        self.run_rounds(workload, 1)
        FakeApi.resync_once = True
        workload.round(2)
        self.assertFalse(FakeApi.resync_once)
        self.assertEqual(workload.device.revision, FakeApi.revision)
        self.assertEqual(workload.device.applied, 1 + len(FakeApi.log))

    def test_the_query_carries_the_cursor_and_the_device(self):
        device = trace_workload.Device("device-1", revision=7, last_id="a", horizon="9")
        query = parse_qs(device.query(2))
        self.assertEqual(
            query,
            {
                "afterRevision": ["7"],
                "limit": ["2"],
                "deviceId": ["device-1"],
                "afterId": ["a"],
                "horizonRevision": ["9"],
            },
        )


class ManifestTests(unittest.TestCase):
    def test_the_workload_job_meets_the_tenant_policies(self):
        result = run_script("workload", "trace-x")
        self.assertEqual(result.returncode, 0, result.stderr)
        (job,) = [doc for doc in yaml.safe_load_all(result.stdout) if doc]
        self.assertEqual(job["kind"], "Job")
        for label in ["app.kubernetes.io/name", "app.kubernetes.io/part-of", "baukit.dev/process"]:
            self.assertIn(label, job["metadata"]["labels"])
        pod = job["spec"]["template"]["spec"]
        container = pod["containers"][0]
        self.assertRegex(container["image"], r"@sha256:[0-9a-f]{64}$")
        self.assertIs(container["securityContext"]["readOnlyRootFilesystem"], True)
        self.assertIn("ephemeral-storage", container["resources"]["limits"])
        volumes = {volume["name"]: volume for volume in pod["volumes"]}
        claims = [
            v["persistentVolumeClaim"] for v in volumes.values() if "persistentVolumeClaim" in v
        ]
        self.assertEqual(claims, [{"claimName": "trace-x-traces"}])
        mounts = {mount["name"]: mount for mount in container["volumeMounts"]}
        self.assertIs(mounts["traces"]["readOnly"], True)
        for volume in volumes.values():
            if "emptyDir" in volume:
                self.assertIn("sizeLimit", volume["emptyDir"])

    def test_the_trace_volume_and_policy_let_only_the_workload_reach_the_api(self):
        result = run_script("workload-volume", "trace-x")
        self.assertEqual(result.returncode, 0, result.stderr)
        docs = {doc["kind"]: doc for doc in yaml.safe_load_all(result.stdout) if doc}
        self.assertEqual(docs["PersistentVolumeClaim"]["metadata"]["name"], "trace-x-traces")
        egress = docs["NetworkPolicy"]["spec"]["egress"]
        self.assertEqual(egress[0]["ports"], [{"protocol": "TCP", "port": 8080}])

    def test_the_chart_values_run_a_local_trace_build_with_the_pvc(self):
        values = run_script("values", "trace-x", "e2e-db")
        self.assertEqual(values.returncode, 0, values.stderr)
        rendered = process_runner.run_process(
            ["helm", "template", "trace-x", str(REPO / "deploy/chart/baukit-app"), "--values", "-"],
            input=values.stdout,
            capture_output=True,
            text=True,
            check=True,
        ).stdout
        docs = {
            (doc["kind"], doc["metadata"]["name"]): doc
            for doc in yaml.safe_load_all(rendered)
            if doc
        }
        for name in ["trace-x-api", "trace-x-worker"]:
            pod = docs["Deployment", name]["spec"]["template"]
            self.assertEqual(pod["metadata"]["labels"]["baukit.dev/e2e-database"], "e2e-db")
            container = pod["spec"]["containers"][0]
            env = {entry["name"]: entry.get("value") for entry in container["env"]}
            self.assertEqual(env["BAUKIT_TRACE_DIR"], "/traces")
            worker_ids = [env[key] for key in env if key.endswith("__WORKER__WORKER_ID")]
            self.assertEqual(worker_ids, ["w1"])
            claims = [
                v["persistentVolumeClaim"]["claimName"]
                for v in pod["spec"]["volumes"]
                if "persistentVolumeClaim" in v
            ]
            self.assertEqual(claims, ["trace-x-traces"])
        self.assertIn("deploymentEnvironment: local", values.stdout)
        workload = run_script("workload", "trace-x").stdout
        url = urlparse(re.search(r"--api-url (\S+)", workload)[1])
        ports = [port["port"] for port in docs["Service", url.hostname]["spec"]["ports"]]
        self.assertIn(url.port or HTTP_PORT, ports)

    def database_secrets(self, *database):
        values = run_script("values", "trace-x", "e2e-db", *database)
        self.assertEqual(values.returncode, 0, values.stderr)
        rendered = process_runner.run_process(
            ["helm", "template", "trace-x", str(REPO / "deploy/chart/baukit-app"), "--values", "-"],
            input=values.stdout,
            capture_output=True,
            text=True,
            check=True,
        ).stdout
        secrets = {}
        for doc in yaml.safe_load_all(rendered):
            if not doc or doc["kind"] not in {"Deployment", "Job"}:
                continue
            pod = doc["spec"]["template"]["spec"]
            secrets[pod["containers"][0]["name"]] = [
                source["secret"]["name"]
                for volume in pod["volumes"]
                for source in volume.get("projected", {}).get("sources", [])
                if "secret" in source
            ]
        return secrets

    def test_only_the_migrate_job_logs_in_as_the_owner_of_the_tables(self):
        self.assertEqual(
            self.database_secrets(),
            {"api": ["e2e-db-login"], "worker": ["e2e-db-login"], "migrate": ["e2e-db-app"]},
        )
        self.assertEqual(
            self.database_secrets("node_drain"),
            {
                "api": ["trace-x-db-url"],
                "worker": ["trace-x-db-url"],
                "migrate": ["trace-x-db-url-migrate"],
            },
        )

    def test_the_chart_values_export_traces_to_the_collector(self):
        values = run_script("values", "trace-x", "e2e-db")
        self.assertEqual(values.returncode, 0, values.stderr)
        rendered = process_runner.run_process(
            ["helm", "template", "trace-x", str(REPO / "deploy/chart/baukit-app"), "--values", "-"],
            input=values.stdout,
            capture_output=True,
            text=True,
            check=True,
        ).stdout
        docs = [doc for doc in yaml.safe_load_all(rendered) if doc]
        collector = "http://otel-collector.observability.svc.cluster.local:4317"
        for doc in docs:
            if doc["kind"] == "Deployment":
                env = {
                    e["name"]: e.get("value")
                    for e in doc["spec"]["template"]["spec"]["containers"][0]["env"]
                }
                self.assertEqual(
                    env["OTEL_EXPORTER_OTLP_ENDPOINT"], collector, doc["metadata"]["name"]
                )
        peers = [
            (peer.get("podSelector", {}).get("matchLabels"), port["port"])
            for doc in docs
            if doc["kind"] == "NetworkPolicy"
            for rule in doc["spec"].get("egress", [])
            for peer in rule.get("to", [])
            for port in rule.get("ports", [])
        ]
        self.assertIn(({"app.kubernetes.io/name": "otel-collector"}, 4317), peers)


class ScriptTests(unittest.TestCase):
    def collect_log(self, text):
        path = Path(tempfile.mkdtemp()) / "collect.log"
        self.addCleanup(shutil.rmtree, path.parent)
        path.write_text(text)
        return run_script("check-collect", str(path))

    def test_check_collect_passes_with_both_models_accepted(self):
        result = self.collect_log(
            "ok out/JobLease/worker-a-0.ndjson\nok out/SyncPull/api-a-0.ndjson\n"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("accepted JobLease 1", result.stdout)

    def test_check_collect_fails_and_prints_the_first_unmatched_line(self):
        result = self.collect_log(
            "ok out/JobLease/worker-a-0.ndjson\nFAIL out/SyncPull/api-a-0.ndjson\n"
            "line 3: no successor state\n"
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("line 3: no successor state", result.stderr)
        self.assertIn("collect accepted no SyncPull trace", result.stderr)

    def test_outage_rounds_count_only_after_the_mark(self):
        log = "ok 1 applied 0\nfail 2: x\nok 3 applied 1\nfail 4: GET\nfail 5: GET\n"
        self.assertEqual(run_script("last-round", stdin=log).stdout.strip(), "5")
        self.assertEqual(run_script("failed-after", "3", stdin=log).stdout.strip(), "2")
        self.assertEqual(run_script("failed-after", "5", stdin=log).stdout.strip(), "0")

    def test_unknown_commands_and_wrong_arity_are_usage_errors(self):
        for args in [("nope",), ("values", "only-one"), ()]:
            result = run_script(*args)
            self.assertEqual(result.returncode, 2, args)
            self.assertIn("trace-fixture.sh build STATE_DIR", result.stderr)

    def test_values_with_shared_db_name_uses_isolated_secret_and_if_not_present(self):
        values = run_script("values", "trace-x", "e2e-shared-postgres", "node_drain")
        self.assertEqual(values.returncode, 0, values.stderr)
        doc = yaml.safe_load(values.stdout)
        self.assertNotIn("backing", doc)
        self.assertEqual(doc["api"]["image"]["pullPolicy"], "IfNotPresent")
        self.assertEqual(doc["worker"]["image"]["pullPolicy"], "IfNotPresent")
        self.assertEqual(doc["migration"]["image"]["pullPolicy"], "IfNotPresent")
        for process in ("api", "worker", "migration"):
            self.assertEqual(
                doc[process]["networkPolicy"]["additionalEgress"],
                [
                    {
                        "to": [
                            {
                                "podSelector": {
                                    "matchLabels": {"cnpg.io/cluster": "e2e-shared-postgres"}
                                }
                            }
                        ],
                        "ports": [{"protocol": "TCP", "port": 5432}],
                    }
                ],
                process,
            )

    def test_shared_database_rejects_invalid_db_name(self):
        result = run_script("shared-database", "ns", "pg", "bad;DROP TABLE x")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn("invalid database name", result.stderr)

    def test_a_shared_database_gets_one_url_for_the_processes_and_one_for_the_owner(self):
        tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tmp)
        calls = tmp / "secrets"
        owner = base64.b64encode(b"postgresql://app:s3@pg-rw.ns:5432/app").decode()
        kubectl = tmp / "kubectl"
        kubectl.write_text(
            "#!/bin/sh\n"
            'case "$*" in\n'
            f"  *'create secret'*) printf '%s %s\\n' \"$6\" \"$7\" >>{calls} ;;\n"
            f"  *'get secret pg-app'*) printf {owner} ;;\n"
            "esac\n"
        )
        kubectl.chmod(0o755)
        env = clean_env(PATH=f"{tmp}:{os.environ['PATH']}")
        result = run_script("shared-database", "ns", "pg", "drain", "x-db-url", env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        variable = "--from-literal=TRACE_FIXTURE__DATABASE__URL"
        self.assertEqual(
            sorted(calls.read_text().splitlines()),
            [
                f"x-db-url {variable}=postgresql://trace_fixture_app:app@pg-rw.ns:5432/drain",
                f"x-db-url-migrate {variable}=postgresql://app:s3@pg-rw.ns:5432/drain",
            ],
        )

    def test_push_pushes_all_three_fixture_images(self):
        tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tmp)
        calls = tmp / "docker.calls"
        docker = tmp / "docker"
        docker.write_text(f'#!/bin/sh\nprintf "%s\\n" "$*" >> "{calls}"\n')
        docker.chmod(0o755)
        env = clean_env(PATH=f"{tmp}:{os.environ['PATH']}")
        result = run_script("push", "127.0.0.1:39123", env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        lines = sorted(calls.read_text().splitlines())
        for suffix in ("", "-migrate", "-worker"):
            self.assertIn(
                f"tag localhost/baukit-e2e/trace-fixture{suffix}:local "
                f"127.0.0.1:39123/baukit-e2e/trace-fixture{suffix}:local",
                lines,
            )
            self.assertIn(
                f"push -q 127.0.0.1:39123/baukit-e2e/trace-fixture{suffix}:local",
                lines,
            )

    def test_check_traces_reuses_baukit_cli_when_set(self):
        tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tmp)
        called = tmp / "cli.calls"
        cli = tmp / "baukit"
        cli.write_text(
            f'#!/bin/sh\nprintf "%s\\n" "$*" >> "{called}"\n'
            'printf "ok out/JobLease/worker.ndjson\\nok out/SyncPull/api.ndjson\\n"\n'
        )
        cli.chmod(0o755)
        out = tmp / "out"
        (out / "traces").mkdir(parents=True)
        env = clean_env(BAUKIT_CLI=str(cli))
        result = run_script("check-traces", "trace-x", str(out), env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("models trace --collect", called.read_text())

    def test_check_traces_resolves_relative_out_before_cd_to_repo_root(self):
        tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tmp)
        called = tmp / "cli.calls"
        cli = tmp / "baukit"
        cli.write_text(
            f'#!/bin/sh\nprintf "%s\\n" "$*" >> "{called}"\n'
            'printf "ok out/JobLease/worker.ndjson\\nok out/SyncPull/api.ndjson\\n"\n'
        )
        cli.chmod(0o755)
        caller = tmp / "subdir"
        out = caller / "rel-out"
        (out / "traces").mkdir(parents=True)
        env = clean_env(BAUKIT_CLI=str(cli))
        result = process_runner.run_process(
            ["bash", str(SCRIPT), "check-traces", "trace-x", "rel-out"],
            cwd=caller,
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"--collect {out / 'traces'} ", called.read_text())

    def needs_fixture(self, *suites):
        dirs = " ".join(f"'{E2E}/tests/{suite}'" if suite else f"'{E2E}/tests'" for suite in suites)
        script = f"source '{E2E}/run.sh'; test_dirs=({dirs}); needs_trace_fixture"
        return process_runner.run_process(
            ["bash", "-c", script], env=clean_env(), capture_output=True, text=True, check=False
        ).returncode

    def test_run_sh_builds_the_fixture_only_for_its_suites(self):
        for suites in [("",), ("postgres-failover",), ("smoke", "node-drain")]:
            self.assertEqual(self.needs_fixture(*suites), 0, suites)
        self.assertEqual(self.needs_fixture("smoke", "netpol"), 1)

    def test_every_suite_that_uses_the_fixture_is_listed_in_run_sh(self):
        users = {
            path.parent.name
            for path in (E2E / "tests").glob("*/chainsaw-test.yaml")
            if "trace-fixture.sh collect" in path.read_text()
        }
        self.assertEqual(users, {"postgres-failover", "node-drain"})
        users |= {
            path.parent.name
            for path in (E2E / "tests").glob("*/values.yaml")
            if "baukit-e2e/trace-fixture" in path.read_text()
        }
        self.assertIn("secret-reload", users)
        for suite in users:
            self.assertEqual(self.needs_fixture(suite), 0, suite)


if __name__ == "__main__":
    unittest.main()
