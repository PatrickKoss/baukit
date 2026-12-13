# Backup check

`baukit policy check`, and with it the `policy` rule of `baukit check`, fails for stored data without a
backup. [Backups of stored data](../guide/cli.md#backups-of-stored-data) lists what counts as one.

## Find what fails

```bash
BAUKIT_ROOT=<baukit> baukit policy check | grep bundle-backup
```

`<baukit>` is a checkout of the baukit version you move to, because the command reads the platform policies
from it. Each line names the overlay, the object and both ways out.

## Add the backup

- **CNPG Cluster.** Copy the ObjectStore, the `spec.plugins` entry and the ScheduledBackup from the
  template's `deploy/gitops/production/backing/postgres-dedicated/postgres.yaml`. A product that lists that component already
  passes.
- **Volume or bucket.** Write a CronJob that copies the data to another store, and put
  `baukit.dev/backup: cronjob/<name>` on the PersistentVolumeClaim, the StatefulSet or the bucket. The
  CronJob has to be in the same namespace and overlay.

## Or say why the data needs none

Set `baukit.dev/backup: none` and `baukit.dev/backup-reason` on the object. For an overlay that drops its
backups on purpose, such as testing, set both under `commonAnnotations` of its `kustomization.yaml`. The
reason is for whoever finds the volume empty one day, so name what was in it and how it comes back.

A patch that deletes the backup from a base has to add the opt-out in the same overlay:

```yaml
patches:
  - target: { group: postgresql.cnpg.io, kind: Cluster }
    patch: |-
      - op: remove
        path: /spec/plugins
      - op: add
        path: /metadata/annotations/baukit.dev~1backup
        value: none
      - op: add
        path: /metadata/annotations/baukit.dev~1backup-reason
        value: Test data. A seed Job recreates it.
```

`op: add` into `annotations` needs the map to exist. Use a strategic merge patch for an object without
annotations.

## Alerts

The platform alert `BaukitCnpgBackupMissing` fires for every Cluster older than 26 hours without a backup
in the cluster itself, also for one that no overlay renders. The same annotation on the Cluster silences
it. Silences and dashboards that match `BaukitCnpgBackupStale` get the new label `cluster`.
