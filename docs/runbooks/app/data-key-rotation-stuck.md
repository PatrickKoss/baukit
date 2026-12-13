# BaukitDataKeyRotationStuck

## Meaning

One step of a key rotation is more than 24 hours past its due time. Either the active key is older than
the ring's limit and has no successor, or a prepared key waits for its activation, or a replaced key
still exists a day after its 24 hours ended.

## Impact

Nothing fails. While an old key exists, a rotation after a leak is not finished, because that key still
opens the rows it sealed.

## First checks

The alert's own signal first:

```promql triage id=rotation-overdue expect="> 86400"
max by (ring) (data_key_rotation_overdue_seconds{service="<service>", environment="<environment>"})
```

The rows that each key still seals. Every version below the active one must fall to zero, except in the
ring `erasure_hashes`, whose rows stay and never raise this alert:

```promql
max by (ring, version) (data_key_rows{service="<service>", environment="<environment>"})
```

Which step waits:

```sql
SELECT version, state, now() - state_changed_at AS age
FROM baukit_data_keys WHERE ring = '<ring>' ORDER BY version;
```

Whether passes fail:

```logql
{service="<service>", environment="<environment>"} | json | level="WARN" or level="ERROR"
```

## Fix

- Rows stay on an old version and `data_key_unopenable_rows` is above zero: follow
  [BaukitDataKeyUnopenable](data-key-unopenable.md).
- Rows stay on an old version and all of them open: a transaction holds a lock on them, and the reseal
  skips locked rows. Find it in `pg_stat_activity` by its age and end it.
- The number of rows falls slowly: the ring has many rows. A pass seals up to 10,000 and the next one
  continues a minute later. Wait.
- No row is left and the key stays `retiring`: a table references the key, but the product's `SealedRows`
  adapter does not count it. Fix the adapter. The foreign key keeps the rows safe until then.
- A pass fails: the log names the cause. See [BaukitDataKeyTooOld](data-key-too-old.md).

Never delete a key by hand and never drop the foreign key to do it. Rows sealed with that key would be
lost.

## Escalation

Product team. Include the version, its state and the number of its rows.
