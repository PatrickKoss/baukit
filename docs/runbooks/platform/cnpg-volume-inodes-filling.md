# BaukitCnpgVolumeInodesFilling

## Meaning

A CNPG volume has used more than 80% of its inodes for 15 minutes. local-path and OpenEBS hostpath
volumes are left out, because the kubelet reports the host filesystem for them.

## Impact

PostgreSQL stores each table, index and WAL segment as files. When the inodes run out it cannot
create files and fails writes, even with free space left.

## First checks

The alert's own signal first:

```promql triage id=inode-usage expect="> 0.8"
max by (namespace, persistentvolumeclaim) (kubelet_volume_stats_inodes_used / kubelet_volume_stats_inodes)
```

```bash
kubectl -n <namespace> exec <pod> -c postgres -- df -i /var/lib/postgresql/data
kubectl -n <namespace> exec <pod> -c postgres -- sh -c \
  'for d in /var/lib/postgresql/data/pgdata/*/; do echo "$(find "$d" | wc -l) $d"; done | sort -n'
```

```promql
kubelet_volume_stats_inodes_used{persistentvolumeclaim="<persistentvolumeclaim>"} / kubelet_volume_stats_inodes{persistentvolumeclaim="<persistentvolumeclaim>"}
```

## Fix

- Many WAL segments in `pg_wal`: see `cnpg-wal-large`.
- Many small tables or partitions: drop the unused ones.
- Grow the volume in the Cluster spec in Git; a larger filesystem gets more inodes.

## Escalation

Page the platform owner above 95%.
