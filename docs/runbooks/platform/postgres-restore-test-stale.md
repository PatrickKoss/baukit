# BaukitPostgresRestoreTestStale

## Meaning

`baukit_restore_test_last_success_timestamp_seconds{cluster="postgres-cluster"}` is older than 35
days for one hour, or absent for one hour once the `postgres-restore-test` CronJob
(`kube_cronjob_created`) is older than 35 days. A cluster younger than that has had no scheduled run
yet and stays quiet. The monthly `postgres-restore-test` CronJob in namespace `postgres`
has not proved that the latest backup restores. It pushes this metric only when it read every
database of the cluster from the restored backup, so one unreadable database also makes it old. The metric lives only in the
`restore-test-pushgateway` pod's memory, so a restarted Pushgateway also makes it absent.

## Impact

Nothing is broken for users today. Nobody knows whether the backups can be restored, so a data-loss
incident could turn out unrecoverable.

## First checks

The alert's own signal first:

```promql triage id=days-since-restore-test expect="> 35"
(time() - baukit_restore_test_last_success_timestamp_seconds) / 86400
```

Age of the last proof in days:

```promql
(time() - baukit_restore_test_last_success_timestamp_seconds{cluster="postgres-cluster"}) / 86400
```

The CronJob is suspended in the base. The local, hetzner and baremetal overlays run it:

```sh
kubectl -n postgres get cronjob postgres-restore-test -o jsonpath='{.spec.suspend} {.status.lastSuccessfulTime}{"\n"}'
kubectl -n postgres get jobs --sort-by=.metadata.creationTimestamp
kubectl -n postgres logs job/<latest-job> --all-containers --prefix --tail=100
```

Did the Pushgateway restart and lose the value?

```sh
kubectl -n postgres get pods -l app.kubernetes.io/name=restore-test-pushgateway
```

Backups and the object store the restore reads from:

```sh
kubectl -n postgres get backups.postgresql.cnpg.io --sort-by=.metadata.creationTimestamp | tail -5
kubectl -n postgres get objectstores.barmancloud.cnpg.io postgres-backups -o yaml
```

## Fix

- Suspended: set `spec.suspend: false` in the overlay, or run it now with
  `kubectl -n postgres create job --from=cronjob/postgres-restore-test restore-test-manual`.
- Pushgateway restarted: run the job by hand as above. The proof itself was fine.
- `databases without a proof` in the log: follow
  [postgres-database-restore-unproven](postgres-database-restore-unproven.md).
- `not enough free storage` in the log: the node needs free disk for a volume as large as the one of
  `postgres-cluster`, plus the free disk below which k3s evicts pods (`RESTORE_DISK_RESERVE_PERCENT`). Free space, or use a StorageClass with Delete policy
  whose volumes lie elsewhere and set `RESTORE_VOLUME_ON_NODE_DISK` to `"false"`.
- The Job failed with `DeadlineExceeded` or `BackoffLimitExceeded`, or its pod is `Pending`: the test evicts
  nothing and is evicted first (`platform-batch`), so the node had no room for the 512 MiB of the job and
  the 512 MiB of the restored cluster. `kubectl -n postgres describe job/<latest-job>` names the reason, and
  `kubectl -n postgres get events --field-selector reason=Preempted` lists evictions of the last hour. Free
  memory, then run it by hand as above.
- The restored cluster never reaches `Ready`: check for room as above, then read the `postgres-cluster-restore-test` pod logs
  before the job's cleanup deletes it, and fix the object store credentials or the missing WAL.

## Escalation

Platform on-call during working hours. If the restore itself fails, treat it as critical and tell
every product owner whose database lives in `postgres-cluster`.
