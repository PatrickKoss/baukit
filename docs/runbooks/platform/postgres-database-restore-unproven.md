# BaukitPostgresDatabaseRestoreUnproven

## Meaning

A CNPG `Database` in namespace `postgres` is older than 35 days, and
`baukit_restore_test_database_last_success_timestamp_seconds` for it is older than 35 days or
missing for one hour. The monthly `postgres-restore-test` CronJob restores the cluster once, reads
every database completely with `pg_dump` and pushes one timestamp per database. The metric lives only
in the memory of the `restore-test-pushgateway` pod, so a restarted Pushgateway makes it missing for
every database. The database `product` has no `Database` object, `BaukitPostgresRestoreTestStale`
covers it.

## Impact

Nothing is broken for users today. Nobody knows whether this database comes back from its backup.

## First checks

Days since the last proof per database. A database without a series was never proven, or the
Pushgateway lost its value:

```promql triage id=days-since-database-proof expect="> 35"
(time() - max by (cluster, database) (baukit_restore_test_database_last_success_timestamp_seconds)) / 86400
```

Read the log of the last run. `read-sentinel` names the database and the error of PostgreSQL:

```sh
kubectl -n postgres get cronjob postgres-restore-test -o jsonpath='{.spec.suspend} {.status.lastSuccessfulTime}{"\n"}'
kubectl -n postgres get jobs --sort-by=.metadata.creationTimestamp
kubectl -n postgres logs job/<latest-job> --all-containers --prefix --tail=200
```

Did the Pushgateway restart and lose the values?

```sh
kubectl -n postgres get pods -l app.kubernetes.io/name=restore-test-pushgateway
```

## Fix

- Every database is missing after a Pushgateway restart, or the CronJob was suspended: run it now with
  `kubectl -n postgres create job --from=cronjob/postgres-restore-test restore-test-manual`.
- `is missing on postgres-cluster-restore-test-rw`: the backup holds no such database. Check the
  backups and the WAL archive with [cnpg-backup-stale](cnpg-backup-stale.md).
- `did not get its roles`: CNPG did not grant the login of the check its roles on the restored
  cluster. The log of the CNPG operator names the reason. The backup is not at fault.
- `could not be read` after `permission denied`, on a platform before 0.56.0: the check read the
  database before CNPG had granted the roles. Update the platform and run the check again.
- `could not be read`: the error of `pg_dump` above that line names the table. Run the same
  `pg_dump` against `postgres-cluster`. If it fails there too, the live data is damaged, otherwise
  the backup is.
- `its name does not fit into the metric`: the test accepts letters, digits, `_`, `.` and `-`. Rename
  the database.
- The run stopped before it read the databases: follow
  [postgres-restore-test-stale](postgres-restore-test-stale.md).

## Escalation

Platform on-call during working hours. If the backup does not hold the data, treat it as critical and
tell the owner of the database.
