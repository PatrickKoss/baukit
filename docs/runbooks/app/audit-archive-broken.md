# BaukitAuditArchiveBroken

## Meaning

The daily archive job reads the objects of the audit archive back, and at least one chain, or one segment of the activity
log, did not hold what the database says when the job last read it: `audit_archive_broken_chains` is above zero in the
newest result of the last 50 hours. An object is missing or its content changed, or the archived entries of a chain do not
link up to the first entry that is still in the database.

A store that does not answer is not a break. The run then fails, and a chain that could not be read counts by its last
result. Only a product
with an archive has the metric. A restart of the worker does not stop the alert. It also stops when no run sets a
result for 50 hours. [BaukitAuditArchiveStale](audit-archive-stale.md) covers that case, so check that a run succeeded
before you call the break solved.

## Impact

The entries in the archive are no longer in the database. If no other copy exists, they are lost as evidence for
ISO 27001, SOC 2 and PCI audits. Treat it as a security incident until you know the cause.

## First checks

The alert's own signal first:

```promql triage id=broken-archives expect="> 0"
max(last_over_time(audit_archive_broken_chains{service="<service>", environment="<environment>"}[50h]))
```

Each worker keeps the result of its own last run. The one with the newest time counts:

```promql
sort_desc(last_over_time(audit_archive_last_verified_timestamp_seconds{service="<service>", environment="<environment>"}[50h]))
```

The log line `audit archive broken` names the chain (`main`, `consent` or `billing`) and the reason. The tenant is
logged at `debug` only:

```logql
{service="<service>", environment="<environment>"} |= "audit archive broken"
```

For the activity log the line is `activity archive broken`, with the id of the segment:

```logql
{service="<service>", environment="<environment>"} |= "activity archive broken"
```

The result of the last check of each chain, and when it was:

```sql
SELECT tenant_id, kind, check_result, checked_at, checked_to
FROM baukit_audit_archive_chains
WHERE first_seq IS NOT NULL AND check_result IS DISTINCT FROM 'intact'
ORDER BY checked_at;
```

The segments of the activity log that failed. The job reads each of them once in 30 days, and a broken one every day:

```sql
SELECT id, check_result, checked_at, first_at, last_at
FROM (SELECT segment.id, object.check_result, object.checked_at, segment.first_at, segment.last_at
      FROM baukit_audit_archive_segments AS segment
      JOIN baukit_audit_archive_objects AS object ON object.segment = segment.id
      WHERE segment.kind = 'activity' AND segment.status = 'stored') AS activity
WHERE check_result = 'broken'
ORDER BY checked_at;
```

A chain without a result waits for its first check. A run of the job reads for 2 minutes and goes on up to 48 times a
day, so a very large archive takes more than one day.

List the objects that the archive must hold for that chain. `<chain>` is the value from the log, or `activity`:

```sql
SELECT segment.tenant_id, segment.kind || '/' || segment.id || '/' || object.part AS name,
       object.length, encode(object.sha256, 'hex') AS sha256, segment.stores, segment.first_at, segment.last_at
FROM baukit_audit_archive_segments AS segment
JOIN baukit_audit_archive_objects AS object ON object.segment = segment.id
WHERE segment.kind = '<chain>' AND segment.status = 'stored'
ORDER BY segment.tenant_id, segment.first_seq, object.part;
```

Compare the names and lengths with a listing of the bucket. When
`stores` names two, compare both buckets. Download each object that differs and the ones of the same length that you doubt,
and compare `sha256sum` with the column `sha256`.

Then find out who changed the bucket: its access log, its lifecycle rules, and the versions and delete markers of the
object if the bucket keeps versions.

## Fix

Do not delete rows of the `baukit_audit_archive_` tables and do not change a digest to make the check pass. That
destroys the evidence the archive exists for.

- An object is missing or changed, and the other bucket or an older version has the content with the right
  `sha256`: keep a copy of the wrong object, then put the right content back under the same name.
- A lifecycle rule deleted objects: remove the rule. The job deletes what expired by itself.
- PostgreSQL was restored from a backup: it can name segments that expired and were deleted after that backup. The
  runs delete those rows again once the wait of 36 hours is over. Wait for two runs after it before you look further, and
  follow [After a restore](audit-archive-refused.md#after-a-restore).
- All objects match their digest, and the reason in the log names a `seq` or a hash: the rows changed and not the
  archive. Follow [BaukitAuditChainBroken](audit-chain-broken.md).
- No copy is left: record which entries are lost, from `first_at` to `last_at`, in the incident log. The alert stays
  until those entries expire, so silence it with a link to that record.

The alert stops once a later run has read the broken chains again and finds them whole, in any worker.

## Escalation

Page the security owner at once, and the product owner with them. Open an incident under
`docs/incident-response.md` unless a known restore or lifecycle rule explains the break.
