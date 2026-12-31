# BaukitAuditArchiveExpiredHeld

## Meaning

An object in the audit archive should have been deleted more than four days ago and is still there:
`audit_archive_oldest_held_age_seconds`. The retention period of its entries is over. The job writes the value at the end
of each run, and the newest value of the last 26 hours counts. It is 0 when no object waits. A product without an archive
does not have the metric.

The job deletes what expired once a day. After the database moved, was restored or failed over to a
replica, it deletes nothing for 36 hours. Four days leave room for that wait and one missed run.

## Impact

Personal data stays longer than the retention policy says. Nothing is lost, and the archive goes on.

## First checks

The alert's own signal first, in days:

```promql triage id=oldest-held-days expect="> 4"
max(last_over_time(audit_archive_oldest_held_age_seconds{service="<service>", environment="<environment>"}[26h])) / 86400
```

The objects that the job began to delete and that the store kept, and the stores of their segments:

```sql
SELECT segment.kind || '/' || segment.id || '/' || object.part AS name, segment.stores, segment.status, segment.last_at
FROM baukit_audit_archive_segments AS segment
JOIN baukit_audit_archive_objects AS object ON object.segment = segment.id
WHERE object.removing OR segment.status IN ('abandoned', 'expiring')
ORDER BY segment.last_at LIMIT 20;
```

The answer of the store is in the log of the worker:

```logql
{service="<service>", environment="<environment>"} |= "archive"
```

## Fix

- The store refuses the delete: look for an object lock, a legal hold, a retention rule of the bucket, or credentials
  without the right to delete. Remove the cause, and the next run deletes the objects. A lock that has to stay must not
  be longer than the retention periods in the policy.
- `stores` names a store that is no longer in the settings of the worker: add it again under the same id until the job
  has deleted the segments, or copy the objects back first when the bucket is gone.
- [BaukitAuditArchiveRefused](audit-archive-refused.md) fires too: fix that first. The job deletes nothing before.
- No query names an object: the job had no time for the cleanup. Look at the runs in
  [BaukitAuditArchiveOverdue](audit-archive-overdue.md).

Do not delete the rows by hand. They are the only record of the names in the store. The alert stops after the first run
that leaves no object behind for more than four days.

## Escalation

Product team. Tell the privacy owner when personal data stayed longer than the period that you told your users.
