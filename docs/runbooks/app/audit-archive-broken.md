# BaukitAuditArchiveBroken

## Meaning

The daily archive job read every object of the audit archive back, and at least one chain does not hold what the
database says: `audit_archive_broken_chains`, the number of such chains, is above zero. An object is missing or its
content changed, or the archived entries do not link up to the first entry that is still in the database.

A store that does not answer is not a break. The run then fails and the metric keeps its last value. Only a product
with an archive has the metric. It is missing after a restart of the worker until the next run, so an alert that stops
with a restart is not solved.

## Impact

The entries in the archive are no longer in the database. If no other copy exists, they are lost as evidence for
ISO 27001, SOC 2 and PCI audits. Treat it as a security incident until you know the cause.

## First checks

The alert's own signal first:

```promql triage id=broken-archives expect="> 0"
max(audit_archive_broken_chains{service="<service>", environment="<environment>"})
```

The log line `audit archive broken` names the chain (`main`, `consent` or `billing`) and the reason. The tenant is
logged at `debug` only:

```logql
{service="<service>", environment="<environment>"} |= "audit archive broken"
```

List the objects that the archive must hold for that chain. `<chain>` is the value from the log:

```sql
SELECT segment.tenant_id, segment.kind || '/' || segment.id || '/' || object.part AS name,
       object.length, encode(object.sha256, 'hex') AS sha256, segment.copies, segment.first_at, segment.last_at
FROM baukit_audit_archive_segments AS segment
JOIN baukit_audit_archive_objects AS object ON object.segment = segment.id
WHERE segment.kind = '<chain>' AND segment.status = 'stored'
ORDER BY segment.tenant_id, segment.first_seq, object.part;
```

Compare the names and lengths with a listing of the bucket, below the prefix that the product configured. With
`copies = 2`, compare both buckets. Download each object that differs and the ones of the same length that you doubt,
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
  next runs delete those rows again. Wait for two runs before you look further.
- All objects match their digest, and the reason in the log names a `seq` or a hash: the rows changed and not the
  archive. Follow [BaukitAuditChainBroken](audit-chain-broken.md).
- No copy is left: record which entries are lost, from `first_at` to `last_at`, in the incident log. The alert stays
  until those entries expire, so silence it with a link to that record.

The alert stops once the next daily run finds every chain whole. With several workers, only the one that ran the job
updates its value. If the alert stays after a good run, restart the worker whose value is old:

```promql
audit_archive_broken_chains{service="<service>", environment="<environment>"}
```

## Escalation

Page the security owner at once, and the product owner with them. Open an incident under
`docs/incident-response.md` unless a known restore or lifecycle rule explains the break.
