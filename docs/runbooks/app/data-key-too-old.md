# BaukitDataKeyTooOld

## Meaning

The active data key of a ring is older than 100 days. The rotation loop makes a new key after 90 days
and activates it five minutes later, so for ten days no pass has finished that work.

## Impact

Nothing fails. The service seals and opens rows with the old key. Until a rotation works, a leaked key
cannot be replaced either.

## First checks

The alert's own signal first:

```promql triage id=data-key-age expect="> 8640000"
max by (ring) (data_key_age_seconds{service="<service>", environment="<environment>"})
```

The time since the loop last finished a pass. `<loop>` is the name that the service gave to
`KeyRotation::run`:

```promql
time() - max by (instance) (background_loop_last_success_timestamp_seconds{service="<service>", environment="<environment>", loop="<loop>"})
```

The error that ends each pass:

```logql
{service="<service>", environment="<environment>"} | json | level="WARN" or level="ERROR"
```

What the ring holds:

```sql
SELECT r.rotation_requested, r.root_key_since, k.version, k.state, k.state_changed_at
FROM baukit_key_rings r JOIN baukit_data_keys k USING (ring)
WHERE ring = '<ring>' ORDER BY k.version;
```

## Fix

- The log names a data key that no root key opens: follow
  [BaukitDataKeyUnopenable](data-key-unopenable.md). A pass stops there and makes no new key.
- The log names the storage: fix the database or the grants on the two tables. The audit entry of a
  change is written in the same transaction, so an error of the audit table stops the rotation too.
- No pass runs and no error appears: the loop is not started or it is stuck. Restart the pods.
- A key is `prepared` for more than an hour: follow
  [BaukitDataKeyRotationStuck](data-key-rotation-stuck.md).

Do not insert or update rows of `baukit_data_keys` by hand. Within a few minutes after the fix, the query
on the age falls to a few minutes.

## Escalation

Product team. Page the platform team when the database refuses the writes.
