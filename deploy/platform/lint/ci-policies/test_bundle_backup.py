"""Runs bundle-backup.yaml with kyverno apply over small renders."""

from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

import bundle_checks
from run_ci_policies import run_command
from run_cluster_policies import parse_report

NAMESPACE = "product"
PLUGIN = "barman-cloud.cloudnative-pg.io"
OPTED_OUT = {
    "baukit.dev/backup": "none",
    "baukit.dev/backup-reason": "seed data, made again by a job",
}
BUCKET_CRD = """---
apiVersion: apiextensions.k8s.io/v1
kind: CustomResourceDefinition
metadata:
  name: {plural}.{group}
spec:
  group: {group}
  names: {{kind: {kind}, listKind: {kind}List, plural: {plural}, singular: {singular}}}
  scope: Namespaced
  versions:
    - name: v1
      served: true
      storage: true
      schema:
        openAPIV3Schema: {{type: object, x-kubernetes-preserve-unknown-fields: true}}
"""
BUCKET_GROUPS = {
    "objectstorage.k8s.io": "BucketClaim",
    "objectbucket.io": "ObjectBucketClaim",
    "source.toolkit.fluxcd.io": "Bucket",
}


def stored(api_version: str, kind: str, spec: dict, annotations: dict | None = None) -> dict:
    metadata: dict = {"name": "data", "namespace": NAMESPACE}
    if annotations is not None:
        metadata["annotations"] = annotations
    return {"apiVersion": api_version, "kind": kind, "metadata": metadata, "spec": spec}


def cluster(annotations: dict | None = None, plugins: list[dict] | None = None) -> dict:
    if plugins is None:
        plugins = [{"name": PLUGIN, "isWALArchiver": True}]
    spec = {"instances": 1, "plugins": plugins}
    return stored("postgresql.cnpg.io/v1", "Cluster", spec, annotations)


def scheduled_backup(name: str = "data", **spec: object) -> dict:
    return {
        "apiVersion": "postgresql.cnpg.io/v1",
        "kind": "ScheduledBackup",
        "metadata": {"name": "daily", "namespace": NAMESPACE},
        "spec": {
            "schedule": "0 0 2 * * *",
            "method": "plugin",
            "pluginConfiguration": {"name": PLUGIN},
            "cluster": {"name": name},
            **spec,
        },
    }


def pvc(annotations: dict | None = None) -> dict:
    return stored("v1", "PersistentVolumeClaim", {"accessModes": ["ReadWriteOnce"]}, annotations)


def stateful_set(claims: bool, annotations: dict | None = None) -> dict:
    spec: dict = {"serviceName": "data", "template": {"spec": {"containers": []}}}
    if claims:
        spec["volumeClaimTemplates"] = [{"metadata": {"name": "data"}, "spec": {}}]
    return stored("apps/v1", "StatefulSet", spec, annotations)


def bucket(group: str, annotations: dict | None = None) -> dict:
    return stored(f"{group}/v1", BUCKET_GROUPS[group], {}, annotations)


def cron_job(suspend: bool = False) -> dict:
    return {
        "apiVersion": "batch/v1",
        "kind": "CronJob",
        "metadata": {"name": "copy", "namespace": NAMESPACE},
        "spec": {"schedule": "0 2 * * *", "suspend": suspend, "jobTemplate": {}},
    }


def findings(*objects: dict) -> list[str]:
    """The message of every fail; any other result than pass, skip or fail is an error."""
    with tempfile.TemporaryDirectory() as work:
        resources = Path(work) / "resources.yaml"
        resources.write_text("".join(f"---\n{json.dumps(obj)}\n" for obj in objects))
        crds = Path(work) / "crds.yaml"
        crds.write_text(
            bundle_checks.CNPG_CRDS.read_text()
            + "".join(
                BUCKET_CRD.format(
                    group=group, kind=kind, plural=f"{kind.lower()}s", singular=kind.lower()
                )
                for group, kind in BUCKET_GROUPS.items()
            )
        )
        context = bundle_checks.write_context(list(objects), Path(work) / "context.json")
        code, output = run_command(
            bundle_checks.apply_command(resources, context, crds, bundle_checks.BACKUP_POLICY)
        )
    report = parse_report(output)
    if report is None:
        raise AssertionError(f"kyverno apply exited {code} without a report:\n{output}")
    results = report.get("results") or []
    unexpected = [row for row in results if row["result"] not in ("pass", "skip", "fail")]
    if unexpected:
        raise AssertionError(f"unexpected results: {unexpected}")
    return [row["message"] for row in results if row["result"] == "fail"]


class BackupCase(unittest.TestCase):
    def assert_one(self, messages: list[str], *parts: str) -> None:
        self.assertEqual(len(messages), 1, messages)
        for part in parts:
            self.assertIn(part, messages[0])


class ClusterTest(BackupCase):
    def test_plugin_and_scheduled_backup_pass(self) -> None:
        self.assertEqual(findings(cluster(), scheduled_backup()), [])

    def test_message_names_both_ways_out(self) -> None:
        self.assert_one(
            findings(cluster(plugins=[])),
            "Cluster data has no backup",
            "plugin",
            "Add",
            "baukit.dev/backup: none",
            "baukit.dev/backup-reason",
        )

    def test_plugin_without_scheduled_backup_fails(self) -> None:
        self.assert_one(findings(cluster()), "no ScheduledBackup in the namespace names it")

    def test_scheduled_backup_of_another_cluster_fails(self) -> None:
        self.assert_one(
            findings(cluster(), scheduled_backup("other")),
            "no ScheduledBackup in the namespace names it",
        )

    def test_suspended_scheduled_backup_fails(self) -> None:
        self.assert_one(
            findings(cluster(), scheduled_backup(suspend=True)), "its ScheduledBackup is suspended"
        )

    def test_scheduled_backup_without_the_plugin_fails(self) -> None:
        self.assert_one(
            findings(cluster(), scheduled_backup(method="volumeSnapshot")),
            "does not use the plugin that archives the WAL",
        )

    def test_disabled_plugin_fails(self) -> None:
        disabled = [{"name": PLUGIN, "isWALArchiver": True, "enabled": False}]
        self.assertTrue(findings(cluster(plugins=disabled), scheduled_backup()))

    def test_plugin_that_does_not_archive_wal_fails(self) -> None:
        self.assertTrue(findings(cluster(plugins=[{"name": PLUGIN}]), scheduled_backup()))


class OptOutTest(BackupCase):
    def test_reason_opts_every_kind_out(self) -> None:
        for obj in (
            cluster(OPTED_OUT, plugins=[]),
            pvc(OPTED_OUT),
            stateful_set(True, OPTED_OUT),
            bucket("objectstorage.k8s.io", OPTED_OUT),
        ):
            with self.subTest(kind=obj["kind"]):
                self.assertEqual(findings(obj), [])

    def test_missing_or_blank_reason_fails(self) -> None:
        for opt_out in (
            {"baukit.dev/backup": "none"},
            {"baukit.dev/backup": "none", "baukit.dev/backup-reason": "  "},
        ):
            for obj in (cluster(opt_out, plugins=[]), pvc(opt_out)):
                with self.subTest(kind=obj["kind"], annotations=opt_out):
                    self.assert_one(findings(obj), "without baukit.dev/backup-reason")

    def test_reason_alone_does_not_opt_out(self) -> None:
        self.assertTrue(findings(pvc({"baukit.dev/backup-reason": "scratch space"})))


class VolumeAndBucketTest(BackupCase):
    def test_unbacked_storage_fails(self) -> None:
        for obj in (
            pvc(),
            stateful_set(True),
            bucket("objectstorage.k8s.io"),
            bucket("objectbucket.io"),
        ):
            with self.subTest(kind=obj["kind"]):
                self.assert_one(
                    findings(obj), "data has no backup", "cronjob/<name>", "baukit.dev/backup: none"
                )

    def test_rendered_cron_job_counts_as_the_backup(self) -> None:
        annotations = {"baukit.dev/backup": "cronjob/copy"}
        for obj in (pvc(annotations), bucket("objectstorage.k8s.io", annotations)):
            with self.subTest(kind=obj["kind"]):
                self.assertEqual(findings(obj, cron_job()), [])

    def test_missing_or_suspended_cron_job_fails(self) -> None:
        claim = pvc({"baukit.dev/backup": "cronjob/copy"})
        self.assert_one(findings(claim), "no running CronJob")
        self.assert_one(findings(claim, cron_job(suspend=True)), "no running CronJob")

    def test_stateless_set_and_flux_bucket_source_are_not_checked(self) -> None:
        self.assertEqual(findings(stateful_set(False), bucket("source.toolkit.fluxcd.io")), [])


if __name__ == "__main__":
    unittest.main()
