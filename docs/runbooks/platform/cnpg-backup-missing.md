# BaukitCnpgBackupMissing

## Meaning

A CNPG `Cluster` is older than 26 hours and none of its instances reported a base backup in that time.
Either it has no backup plugin, or the plugin runs and no backup has finished. A cluster that says it
needs no backup with `baukit.dev/backup: none` does not raise this alert.

The age and the annotation come from `baukit_cnpg_cluster_created_timestamp_seconds`, which the
`customResourceState` config of kube-state-metrics in `deploy/platform/observability-stack` exports.

## Impact

Losing the volume of this cluster loses its database. There is nothing to restore from.

## First checks

The alert's own signal first:

```promql triage id=hours-since-creation expect="> 26"
(time() - max by (namespace, cluster) (baukit_cnpg_cluster_created_timestamp_seconds{backup!="none"})) / 3600
```

```bash
kubectl -n <namespace> get cluster <cluster> -o jsonpath='{.spec.plugins}{"\n"}'
kubectl -n <namespace> get scheduledbackups,backups.postgresql.cnpg.io
kubectl -n <namespace> logs <cluster>-1 -c plugin-barman-cloud --since=26h | grep -i backup
```

```promql
barman_cloud_cloudnative_pg_io_last_available_backup_timestamp{namespace="<namespace>"}
```

The plugin reports 0 until the first backup finishes. No series at all means that the cluster has no
plugin or that Prometheus does not scrape it. `BaukitCnpgExporterAbsent` fires in the second case.

## Fix

- No `barman-cloud.cloudnative-pg.io` in `spec.plugins`: add the plugin, its ObjectStore and a daily
  ScheduledBackup. `deploy/platform/postgres-cluster` has all three.
- No ScheduledBackup, or a suspended one: create or resume it.
- The last Backup is `failed`: read its `status.error` and follow `cnpg-backup-stale`.
- The data needs no backup: annotate the Cluster in Git with `baukit.dev/backup: none` and
  `baukit.dev/backup-reason`. The alert clears with the next scrape.
- The cluster is hibernated and has no running instance: silence the alert until it wakes up.

`baukit policy check` finds the first two causes before the manifests reach a cluster.

## Escalation

Page the owner of the database. Do not delete or move the volume before a backup has finished.
