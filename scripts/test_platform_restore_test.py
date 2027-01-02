"""Runs the shell scripts of postgres-cluster/restore-test.yaml against stubbed tools."""

from __future__ import annotations

import contextlib
import json
import os
import re
import shutil
import signal
import subprocess
import tempfile
import textwrap
import time
import unittest
from dataclasses import dataclass
from pathlib import Path
from typing import IO, Any, ClassVar

import yaml
from process_runner import start_process

PLATFORM = Path(__file__).resolve().parent.parent / "deploy/platform"
SCRIPT_TIMEOUT_SECONDS = 120


def read_from_start(stream: IO[str]) -> str:
    stream.seek(0)
    return stream.read()


def write_stub(directory: Path, name: str, body: str) -> None:
    path = directory / name
    path.write_text("#!/usr/bin/env bash\nset -eu\n" + body)
    path.chmod(0o755)


@dataclass(frozen=True)
class Stubs:
    lost_connections: int = 0
    unreadable: str = ""
    restored: tuple[str, ...] = ("product", "shop")
    source: tuple[str, ...] = ("product", "shop")
    size: str = "10Gi"
    free_mib: int = 100_000


class RestoreTestScriptTest(unittest.TestCase):
    RESTORE_HOST = "postgres-cluster-restore-test-rw"
    READER_ROLE: ClassVar = {
        "name": "product_owner",
        "ensure": "present",
        "login": True,
        "bypassrls": True,
        "inRoles": ["pg_read_all_data", "shop"],
    }

    def setUp(self) -> None:
        self.manifest = list(
            yaml.safe_load_all((PLATFORM / "postgres-cluster/restore-test.yaml").read_text())
        )
        cronjob = next(doc for doc in self.manifest if doc["kind"] == "CronJob")
        pod = cronjob["spec"]["jobTemplate"]["spec"]["template"]["spec"]
        self.writer = pod["initContainers"][0]
        self.restorer, self.reader = pod["containers"]
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        self.applied = self.work / "applied.yaml"
        self.pushed = self.work / "pushed.txt"
        self.kubectl_log = self.work / "kubectl.txt"
        self.read_log = self.work / "read.txt"
        self.dumped = self.work / "dumped.txt"
        self.patch = self.work / "patch.json"
        self.wait_stub = ":"
        self.sql = self.work / "sentinel.sql"
        self.sentinel_file = self.work / "sentinel"
        self.pgpass = self.work / "pgpass"
        credentials = self.work / "db-credentials"
        credentials.mkdir()
        credentials.joinpath("username").write_text("product_owner")
        credentials.joinpath("password").write_text("sec:ret")

    def container_env(self, container: dict[str, Any], **values: str) -> dict[str, str]:
        names = {item["name"] for item in container["env"]}
        for name in values:
            self.assertIn(name, names)
        return {
            **os.environ,
            **{item["name"]: item["value"] for item in container["env"] if "value" in item},
            "PATH": f"{self.work}{os.pathsep}{os.environ['PATH']}",
            "POD_NAMESPACE": "postgres",
            "SENTINEL_FILE": str(self.sentinel_file),
            "WORK_DIR": str(self.work),
            **values,
        }

    def script(self, container: dict[str, Any]) -> str:
        return textwrap.dedent(container["args"][0]).replace(
            "/db-credentials/", f"{self.work}/db-credentials/"
        )

    def run_script(
        self, container: dict[str, Any], env: dict[str, str]
    ) -> subprocess.CompletedProcess[str]:
        """Run a container's script and end what it left running, as the container's end would."""
        with (
            tempfile.TemporaryFile("w+") as stdout,
            tempfile.TemporaryFile("w+") as stderr,
            start_process(
                ["sh", "-ec", self.script(container)],
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=stdout,
                stderr=stderr,
                start_new_session=True,
            ) as process,
        ):
            try:
                returncode = process.wait(timeout=SCRIPT_TIMEOUT_SECONDS)
            finally:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
            return subprocess.CompletedProcess(
                process.args, returncode, read_from_start(stdout), read_from_start(stderr)
            )

    def writer_env(self) -> dict[str, str]:
        return self.container_env(
            self.writer,
            POD_NAME="postgres-restore-test-abc",
            PGHOST="postgres-cluster-rw",
            PGDATABASE="product",
            PGPASSFILE=str(self.pgpass),
            WAIT_SECONDS="300",
        )

    def assert_reads_mounted_credentials(self, container: dict[str, Any]) -> None:
        self.assertFalse({item["name"] for item in container["env"]} & {"PGUSER", "PGPASSWORD"})
        mounts = {mount["name"]: mount["mountPath"] for mount in container["volumeMounts"]}
        self.assertEqual(mounts["db-credentials"], "/db-credentials")
        cronjob = next(doc for doc in self.manifest if doc["kind"] == "CronJob")
        volumes = cronjob["spec"]["jobTemplate"]["spec"]["template"]["spec"]["volumes"]
        volume = next(v for v in volumes if v["name"] == "db-credentials")
        self.assertEqual(volume["secret"]["secretName"], "product-db-credentials")

    def stub_psql(self, probe_failures: int = 0) -> Path:
        probes = self.work / "psql-probe.calls"
        write_stub(
            self.work,
            "psql",
            f"""case "$*" in
  *"select 1"*)
    echo x >> "{probes}"
    [ "$(wc -l < "{probes}")" -gt {probe_failures} ] ;;
  *"FROM pg_database"*) printf 'product\\nshop\\n' ;;
  *)
    printf "%s\\n" "$*" > "{self.sql}.args"
    cat > "{self.sql}" ;;
esac
""",
        )
        write_stub(self.work, "sleep", "")
        return probes

    def write_sentinel(self) -> str:
        self.stub_psql()
        result = self.run_script(self.writer, self.writer_env())
        self.assertEqual(result.returncode, 0, result.stderr)
        return self.sentinel_file.read_text().strip()

    def test_writer_waits_until_the_database_accepts_queries(self):
        probes = self.stub_psql(probe_failures=2)
        result = self.run_script(self.writer, self.writer_env())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(probes.read_text().splitlines()), 3)
        self.assertTrue(self.sql.exists())

    def test_writer_gives_up_when_the_database_stays_unreachable(self):
        self.stub_psql(probe_failures=1000)
        env = {**self.writer_env(), "WAIT_SECONDS": "0"}
        result = self.run_script(self.writer, env)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("database product not reachable as product_owner after 0s", result.stderr)
        self.assertFalse(self.sql.exists())

    def stub_restored_psql(self, restored_token: str | None, stubs: Stubs) -> None:
        attempts = self.work / "psql-read.calls"
        for host, names in (
            (self.RESTORE_HOST, stubs.restored),
            ("postgres-cluster-rw", stubs.source),
        ):
            self.work.joinpath(host).write_text("".join(f"{name}\n" for name in names))
        sentinel = (
            f"printf %s {restored_token!r}"
            if restored_token is not None
            else "echo 'relation \"baukit_restore_sentinel\" does not exist' >&2; exit 1"
        )
        write_stub(
            self.work,
            "psql",
            f"""host="$PGHOST"
[ "$1" != -h ] || host="$2"
case "$*" in
  *"select 1"*) exit 0 ;;
  *baukit_restore_sentinel*)
    echo x >> "{attempts}"
    [ "$(wc -l < "{attempts}")" -gt {stubs.lost_connections} ] || exit 2
    printf "%s\\n" "$host $PGUSER $PGDATABASE $PGSSLMODE $*" >> "{self.read_log}"
    {sentinel} ;;
  *json_build_object*) printf %s '{json.dumps(self.READER_ROLE)}' ;;
  *"SELECT rolbypassrls"*) if [ -s "{self.patch}" ]; then echo t; else echo f; fi ;;
  *"count(*)"*)
    name="$(printf %s "$*" | sed "s/.*datname = '//; s/'.*//")"
    grep -cFx -- "$name" "{self.work}/$host" || true ;;
esac
""",
        )

    def reader_env(self, **values: str) -> dict[str, str]:
        return self.container_env(
            self.reader,
            PGDATABASE="product",
            PGSSLMODE="require",
            PGPASSFILE=str(self.pgpass),
            **{"WAIT_SECONDS": "300", "POLL_SECONDS": "0", **values},
        )

    def run_restore(
        self,
        storage_class: str,
        restored_token: str | None,
        *,
        reader: bool = True,
        stubs: Stubs | None = None,
        **values: str,
    ) -> subprocess.CompletedProcess[str]:
        stubs = stubs or Stubs()
        write_stub(
            self.work,
            "kubectl",
            f"""printf "%s\\n" "$*" >> "{self.kubectl_log}"
case "$1 $2" in
  "apply -f") cat >> "{self.applied}"; echo --- >> "{self.applied}" ;;
  "-n postgres")
    case "$3 $4 $5" in
      "get backup "*) printf completed ;;
      "get cluster postgres-cluster") printf %s "{stubs.size}" ;;
      "patch cluster "*) printf "%s" "$9" > "{self.patch}" ;;
      "wait "*) {self.wait_stub} ;;
    esac ;;
esac
""",
        )
        write_stub(
            self.work, "wget", f'echo "${{*: -1}}" >> "{self.pushed}"; cat >> "{self.pushed}"\n'
        )
        write_stub(
            self.work,
            "df",
            "echo Filesystem 1024-blocks Used Available Capacity Mounted on\n"
            f"echo /dev/sda1 {200_000 * 1024} 0 {stubs.free_mib * 1024} 0% /work\n",
        )
        write_stub(
            self.work,
            "pg_dump",
            f'echo "$2" >> "{self.dumped}"; [ "$2" != "{stubs.unreadable}" ]\n',
        )
        write_stub(self.work, "sleep", f"exec {shutil.which('sleep')} 0.01\n")
        self.stub_restored_psql(restored_token, stubs)
        env = self.container_env(
            self.restorer,
            RESTORE_STORAGE_CLASS=storage_class,
            JOB_NAME="postgres-restore-test-29000000",
            JOB_UID="0b5c9a8e-1111-4222-8333-444455556666",
            POD_NAME="postgres-restore-test-abc",
            POD_UID="7c1d2e3f-1111-4222-8333-444455556666",
            POD_IP="10.42.1.7",
            NODE_NAME="node-a",
            **{
                "BACKUP_TIMEOUT_SECONDS": "5",
                "READ_TIMEOUT_SECONDS": "30",
                "CHECK_TIMEOUT_SECONDS": "30",
                "POLL_SECONDS": "0",
                **values,
            },
        )
        if not reader:
            return self.run_script(self.restorer, env)
        with start_process(
            ["sh", "-ec", self.script(self.reader)],
            env=self.reader_env(),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        ) as reading:
            result = self.run_script(self.restorer, env)
            _, self.reader_stderr = reading.communicate(timeout=30)
        self.reader_returncode = reading.returncode
        return result

    def kubectl_calls(self) -> list[str]:
        return self.kubectl_log.read_text().splitlines()

    def assert_restore_cluster_deleted(self) -> None:
        self.assertIn(
            "-n postgres delete cluster postgres-cluster-restore-test "
            "--ignore-not-found=true --wait=false",
            self.kubectl_calls(),
        )

    def applied_docs(self) -> list[dict[str, Any]]:
        return [doc for doc in yaml.safe_load_all(self.applied.read_text()) if doc]

    def restored_cluster(self) -> dict[str, Any]:
        return next(doc for doc in self.applied_docs() if doc["kind"] == "Cluster")

    def test_scheduled_backup_runs_once_at_creation(self) -> None:
        schedule = yaml.safe_load((PLATFORM / "postgres-cluster/scheduledbackup.yaml").read_text())
        self.assertIs(schedule["spec"]["immediate"], True)

    def test_writer_upserts_a_fresh_sentinel_row_with_product_credentials(self) -> None:
        token = self.write_sentinel()
        self.assertRegex(token, r"^\d{8}T\d{6}Z-postgres-restore-test-abc$")
        self.assertIn(f"token={token}", (self.sql.parent / "sentinel.sql.args").read_text())
        sql = self.sql.read_text()
        self.assertIn("CREATE TABLE IF NOT EXISTS baukit_restore_sentinel", sql)
        self.assertIn(
            "ON CONFLICT (id) DO UPDATE SET token = EXCLUDED.token, written_at = now()", sql
        )
        self.assertEqual(self.pgpass.read_text(), "*:*:*:*:sec\\:ret")
        self.assert_reads_mounted_credentials(self.writer)

    def test_restored_sentinel_round_trip_pushes_the_metric(self) -> None:
        token = self.write_sentinel()
        result = self.run_restore("", token)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"restored sentinel {token} matches", result.stdout)
        backup = next(doc for doc in self.applied_docs() if doc["kind"] == "Backup")
        self.assertEqual(
            backup["spec"],
            {
                "method": "plugin",
                "cluster": {"name": "postgres-cluster"},
                "pluginConfiguration": {"name": "barman-cloud.cloudnative-pg.io"},
            },
        )
        self.assertEqual(self.reader_returncode, 0, self.reader_stderr)
        self.assertIn("baukit_restore_test_last_success_timestamp_seconds", self.pushed.read_text())
        self.assert_restore_cluster_deleted()

    def test_sentinel_is_read_over_the_network_without_exec(self) -> None:
        token = self.write_sentinel()
        self.assertEqual(self.run_restore("", token).returncode, 0)
        self.assertFalse(any(" exec " in f" {call} " for call in self.kubectl_calls()))
        (read,) = self.read_log.read_text().splitlines()
        self.assertTrue(
            read.startswith(f"{self.RESTORE_HOST} product_owner product require "), read
        )
        self.assertIn("SELECT token FROM baukit_restore_sentinel WHERE id = 1", read)
        self.assertNotIn("sec:ret", read)
        self.assert_reads_mounted_credentials(self.reader)
        restorer_env = {item["name"] for item in self.restorer["env"]}
        self.assertFalse(restorer_env & {"PGUSER", "PGPASSWORD"})

    def test_sentinel_read_survives_the_restored_pod_being_replaced(self) -> None:
        token = self.write_sentinel()
        result = self.run_restore("", token, stubs=Stubs(lost_connections=2))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.reader_returncode, 0, self.reader_stderr)
        self.assertIn(f"restored sentinel {token} matches", result.stdout)

    def test_role_cannot_exec_or_read_pods(self) -> None:
        role = next(doc for doc in self.manifest if doc["kind"] == "Role")
        resources = {resource for rule in role["rules"] for resource in rule["resources"]}
        self.assertEqual(resources, {"clusters", "backups"})

    def test_failed_read_fails_and_deletes_the_restore_cluster(self) -> None:
        self.write_sentinel()
        result = self.run_restore("", None)
        self.assertNotEqual(result.returncode, 0)
        reason = f"reading baukit_restore_sentinel from {self.RESTORE_HOST} failed"
        self.assertIn(f"read-sentinel failed: {reason}", result.stderr)
        self.assertNotEqual(self.reader_returncode, 0)
        self.assertFalse(self.pushed.exists())
        self.assert_restore_cluster_deleted()

    def test_silent_reader_times_out_and_deletes_the_restore_cluster(self) -> None:
        token = self.write_sentinel()
        result = self.run_restore("", token, reader=False, READ_TIMEOUT_SECONDS="0")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("read-sentinel did not report within 0s", result.stderr)
        self.assertFalse(self.pushed.exists())
        self.assert_restore_cluster_deleted()

    def test_reader_gives_up_when_the_restored_database_stays_unreachable(self) -> None:
        write_stub(self.work, "psql", "exit 2\n")
        write_stub(self.work, "sleep", "")
        (self.work / "restored-host").write_text(f"{self.RESTORE_HOST}\n")
        result = self.run_script(self.reader, self.reader_env(WAIT_SECONDS="0"))
        self.assertNotEqual(result.returncode, 0)
        message = f"database product on {self.RESTORE_HOST} not reachable as product_owner after 0s"
        self.assertIn(message, result.stderr)
        self.assertEqual((self.work / "read-failed").read_text().strip(), message)

    def test_reader_exits_when_the_restore_ends_before_the_cluster_is_ready(self) -> None:
        write_stub(self.work, "psql", "exit 2\n")
        (self.work / "restore-done").touch()
        result = self.run_script(self.reader, self.reader_env())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.work / "read-failed").exists())

    def test_backup_is_owned_by_the_job_from_the_downward_api(self) -> None:
        token = self.write_sentinel()
        result = self.run_restore("", token)
        self.assertEqual(result.returncode, 0, result.stderr)
        backup = next(doc for doc in self.applied_docs() if doc["kind"] == "Backup")
        self.assertEqual(backup["metadata"]["labels"], {"baukit.dev/restore-test": "true"})
        self.assertEqual(
            backup["metadata"]["ownerReferences"],
            [
                {
                    "apiVersion": "batch/v1",
                    "kind": "Job",
                    "name": "postgres-restore-test-29000000",
                    "uid": "0b5c9a8e-1111-4222-8333-444455556666",
                    "controller": False,
                    "blockOwnerDeletion": False,
                }
            ],
        )
        env = {item["name"]: item for item in self.restorer["env"]}
        self.assertEqual(
            env["JOB_NAME"]["valueFrom"]["fieldRef"]["fieldPath"],
            "metadata.labels['batch.kubernetes.io/job-name']",
        )
        self.assertEqual(
            env["JOB_UID"]["valueFrom"]["fieldRef"]["fieldPath"],
            "metadata.labels['batch.kubernetes.io/controller-uid']",
        )
        cronjob = next(
            doc
            for doc in yaml.safe_load_all(
                (PLATFORM / "postgres-cluster/restore-test.yaml").read_text()
            )
            if doc["kind"] == "CronJob"
        )
        self.assertEqual(cronjob["spec"]["successfulJobsHistoryLimit"], 1)
        self.assertEqual(cronjob["spec"]["failedJobsHistoryLimit"], 2)

    def test_missing_sentinel_fails_without_pushing(self) -> None:
        self.write_sentinel()
        result = self.run_restore("", "")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("sentinel missing in the restored cluster", result.stderr)
        self.assertFalse(self.pushed.exists())

    def test_old_sentinel_fails_without_pushing(self) -> None:
        self.write_sentinel()
        result = self.run_restore("", "20260101T000000Z-postgres-restore-test-old")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("does not match", result.stderr)
        self.assertFalse(self.pushed.exists())

    def test_unwritten_sentinel_fails_before_the_backup(self) -> None:
        self.sentinel_file.write_text("")
        result = self.run_restore("", "")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no sentinel was written", result.stderr)
        self.assertFalse(self.applied.exists())
        self.assertEqual(self.reader_returncode, 0, self.reader_stderr)

    def test_restore_cluster_uses_the_configured_storage_class(self) -> None:
        token = self.write_sentinel()
        self.assertEqual(self.run_restore("hcloud-volumes-delete", token).returncode, 0)
        cluster = self.restored_cluster()
        self.assertEqual(cluster["metadata"]["name"], "postgres-cluster-restore-test")
        self.assertIs(cluster["spec"]["enablePDB"], False)
        self.assertEqual(
            cluster["spec"]["storage"],
            {"size": "10Gi", "storageClass": "hcloud-volumes-delete"},
        )

    def test_restore_cluster_defaults_to_the_default_storage_class(self) -> None:
        token = self.write_sentinel()
        self.assertEqual(self.run_restore("", token).returncode, 0)
        self.assertEqual(self.restored_cluster()["spec"]["storage"], {"size": "10Gi"})

    def pushed_groups(self) -> list[str]:
        if not self.pushed.exists():
            return []
        return re.findall(r"/metrics/job/baukit_restore_test(\S*)$", self.pushed.read_text(), re.M)

    def test_every_database_is_read_from_one_restore_and_gets_its_own_proof(self) -> None:
        result = self.run_restore("", self.write_sentinel())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.dumped.read_text().split(), ["product", "shop"])
        self.assertEqual(self.pushed_groups(), ["/database/product", "/database/shop", ""])
        self.assertRegex(
            self.pushed.read_text(),
            r"baukit_restore_test_database_last_success_timestamp_seconds"
            r'\{cluster="postgres-cluster"\} \d+',
        )
        clusters = [doc for doc in self.applied_docs() if doc["kind"] == "Cluster"]
        self.assertEqual(len(clusters), 1)

    def test_an_unreadable_database_fails_the_run_and_the_others_keep_their_proof(self) -> None:
        result = self.run_restore("", self.write_sentinel(), stubs=Stubs(unreadable="shop"))
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "databases without a proof, see the log of read-sentinel: shop", result.stderr
        )
        self.assertEqual(self.dumped.read_text().split(), ["product", "shop", "shop", "shop"])
        self.assertEqual(self.pushed_groups(), ["/database/product"])
        self.assert_restore_cluster_deleted()

    def test_a_database_missing_from_the_restore_fails_the_run(self) -> None:
        result = self.run_restore("", self.write_sentinel(), stubs=Stubs(restored=("product",)))
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"database shop is missing on {self.RESTORE_HOST}", self.reader_stderr)
        self.assertEqual(self.pushed_groups(), ["/database/product"])

    def test_a_database_dropped_during_the_run_needs_no_proof(self) -> None:
        result = self.run_restore(
            "", self.write_sentinel(), stubs=Stubs(restored=("product",), source=("product",))
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("database shop was dropped during this run", result.stdout)
        self.assertEqual(self.pushed_groups(), ["/database/product", ""])

    def test_only_this_pod_reads_the_restored_databases_and_without_superuser(self) -> None:
        self.assertEqual(self.run_restore("", self.write_sentinel()).returncode, 0)
        spec = self.restored_cluster()["spec"]
        self.assertEqual(
            spec["postgresql"]["pg_hba"],
            ["hostssl all all 10.42.1.7/32 scram-sha-256", "host all all all reject"],
        )
        self.assertNotIn("enableSuperuserAccess", spec)
        roles = json.loads(self.patch.read_text())["spec"]["managed"]["roles"]
        self.assertEqual(roles, [self.READER_ROLE])
        (patch,) = [call for call in self.kubectl_calls() if " patch " in call]
        self.assertTrue(
            patch.startswith("-n postgres patch cluster postgres-cluster-restore-test ")
        )

    def test_the_manifest_reads_one_secret(self) -> None:
        cronjob = next(doc for doc in self.manifest if doc["kind"] == "CronJob")
        pod = cronjob["spec"]["jobTemplate"]["spec"]["template"]["spec"]
        secrets = [v["secret"]["secretName"] for v in pod["volumes"] if "secret" in v]
        self.assertEqual(secrets, ["product-db-credentials"])

    def test_too_little_free_storage_fails_before_the_backup(self) -> None:
        result = self.run_restore("", self.write_sentinel(), stubs=Stubs(free_mib=20_000))
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "not enough free storage: node node-a has 20000 MiB free, the restore needs 20240 MiB",
            result.stderr,
        )
        self.assertFalse(self.applied.exists())

    def test_the_volume_is_as_large_as_the_source_and_stays_on_the_checked_node(self) -> None:
        self.assertEqual(
            self.run_restore("", self.write_sentinel(), stubs=Stubs(size="30Gi")).returncode, 0
        )
        spec = self.restored_cluster()["spec"]
        self.assertEqual(spec["storage"], {"size": "30Gi"})
        self.assertEqual(spec["affinity"], {"nodeSelector": {"kubernetes.io/hostname": "node-a"}})

    def test_a_network_volume_needs_no_disk_on_the_node(self) -> None:
        token = self.write_sentinel()
        result = self.run_restore(
            "", token, stubs=Stubs(free_mib=1), RESTORE_VOLUME_ON_NODE_DISK="false"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("affinity", self.restored_cluster()["spec"])

    def test_a_leftover_cluster_is_deleted_before_the_run_and_the_new_one_belongs_to_the_pod(
        self,
    ) -> None:
        self.assertEqual(self.run_restore("", self.write_sentinel()).returncode, 0)
        calls = self.kubectl_calls()
        self.assertIn("delete cluster postgres-cluster-restore-test", calls[0])
        self.assertIn("--wait=true", calls[0])
        (owner,) = self.restored_cluster()["metadata"]["ownerReferences"]
        self.assertEqual(
            (owner["kind"], owner["name"], owner["uid"]),
            ("Pod", "postgres-restore-test-abc", "7c1d2e3f-1111-4222-8333-444455556666"),
        )

    def test_a_stopped_run_deletes_the_restored_cluster_at_once(self) -> None:
        token = self.write_sentinel()
        waiting = self.work / "waiting"
        self.wait_stub = f"touch {waiting}; exec {shutil.which('sleep')} 20"
        script = self.script(self.restorer)
        self.run_script = lambda _container, env: self.terminate_while(script, env, waiting)
        started = time.monotonic()
        result = self.run_restore("", token, reader=False)
        self.assertLess(time.monotonic() - started, 15)
        self.assertEqual(result.returncode, 143)
        self.assert_restore_cluster_deleted()
        self.assertTrue((self.work / "restore-done").exists())

    def terminate_while(
        self, script: str, env: dict[str, str], waiting: Path
    ) -> subprocess.CompletedProcess[str]:
        with start_process(
            ["sh", "-ec", script],
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        ) as process:
            try:
                deadline = time.monotonic() + 10
                while not waiting.exists() and time.monotonic() < deadline:
                    time.sleep(0.02)
                process.send_signal(signal.SIGTERM)
                returncode = process.wait(timeout=15)
            finally:
                os.killpg(process.pid, signal.SIGKILL)
        return subprocess.CompletedProcess(process.args, returncode, "", "")

    def test_the_reader_stops_when_the_restore_container_was_killed(self) -> None:
        write_stub(self.work, "sleep", "")
        (self.work / "alive").write_text("1000\n")
        result = self.run_script(self.reader, self.reader_env())
        self.assertEqual(result.returncode, 143)
        self.assertIn("restore-test was killed", result.stderr)

    def test_only_a_killed_pod_gets_a_second_attempt(self) -> None:
        cronjob = next(doc for doc in self.manifest if doc["kind"] == "CronJob")
        job = cronjob["spec"]["jobTemplate"]["spec"]
        self.assertEqual(job["backoffLimit"], 1)
        (rule,) = job["podFailurePolicy"]["rules"]
        self.assertEqual(rule["action"], "FailJob")
        self.assertEqual(rule["onExitCodes"], {"operator": "NotIn", "values": [137, 143]})


if __name__ == "__main__":
    unittest.main()
