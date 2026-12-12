# BaukitCnpgXidWraparoundImminent

## Meaning

The oldest unfrozen transaction ID of a database is more than 1.5 billion transactions old.
PostgreSQL refuses writes near 2.1 billion to prevent transaction ID wraparound.

## Impact

Once PostgreSQL reaches the limit, every write to the database fails until someone vacuums it by
hand. Depending on write rate that can be hours away.

## First checks

The alert's own signal first:

```promql triage id=xid-age expect="> 1.5e9"
max by (namespace, pod, datname) (cnpg_pg_database_xid_age)
```

Follow the checks in `cnpg-xid-age-high` to find the oldest tables and what holds back the freeze
horizon.

```promql
deriv(cnpg_pg_database_xid_age{pod="<pod>", datname="<datname>"}[1h])
```

## Fix

1. Remove the blocker: end long transactions, roll back old prepared transactions, drop inactive
   replication slots.
2. Run `VACUUM (FREEZE, VERBOSE)` on the oldest tables of the database, largest age first.
3. Watch `cnpg_pg_database_xid_age` fall before you stand down.

## Escalation

Page the platform owner now.
