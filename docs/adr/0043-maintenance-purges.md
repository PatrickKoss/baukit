# ADR 0043: Each crate exports its purges, and one run per product executes them

## Status
Accepted, 2026-12-13.

## Context
Several baukit crates ship tables whose rows expire: browser sessions, API tokens, finished jobs, push claims and
receipts, OAuth states, data subject requests, platform receipts and the audit log. Synced tables keep tombstones.
Each crate had a purge function, and each product had to call it. Nothing noticed a table that nobody purged, and a
new table in a crate meant a change in every product.

The list of purges needs a place that every product gets with a version bump. Two designs were compared:

- **One crate with every purge.** It either holds the SQL for every table or depends on every crate with a
  table. The SQL would sit apart from the crate that knows the lock order, and the audit log cannot be purged
  with a `DELETE` at all, because retention verifies the chains and moves an anchor. A dependency on every
  crate would pull the suite, push and sync code into products that use none of it.
- **A small list type that every crate fills.** `baukit-core` defines the type and each crate exports its own
  entries.

## Decision
- `baukit_core::maintenance::Purges` is a list of named purges. It depends on no database crate.
- Every crate with expiring tables exports `purges(...)`, which covers all its tables. A new table joins that
  function, so a product gets its purge with the version bump. `baukit-sync` builds its purges from the
  product's `TombstoneTable` list, because the product owns those tables.
- `baukit_ops::maintenance::Maintenance` runs a list. It works in batches, goes on after a failed purge, skips a
  table that the database does not have, and counts rows and outcomes by table.
- `MaintenanceJob` runs it as a daily job in the worker. A product without a worker runs the same list through
  its `purge` binary in a CronJob. Both call `maintenance(pool)` in the product's `maintenance.rs`.
- A purge reports what it cannot repair, such as a broken audit chain, as `findings`. The job succeeds with them,
  because a metric and its alert report them. The binary exits with an error, because nothing scrapes it.
- A purge never removes unfinished work. Pending data subject operations and pending, running and failed jobs
  stay. The tables of `baukit-erasure` have no purge, because a fence keeps an erased account from returning.

## Enforced by
- `baukit check maintenance`. It fails when a migration creates one of these tables and no code purges it. An
  entry under `[maintenance.unpurged-tables]` keeps a table, with a reason.
- `a_failed_purge_leaves_the_others_running` in `rust/crates/baukit-ops/src/maintenance/tests.rs`.
- `purge_never_removes_a_pending_erasure` in `rust/crates/baukit-data-subject/tests/server.rs` and
  `the_maintenance_purge_keeps_failed_running_and_recent_jobs` in `rust/crates/baukit-jobs/tests/postgres.rs`.
- `deploy/observability/tests/maintenance.rules.test.yml` tests the alerts for a run that does not start or whose
  purge fails.
- Nothing checks that a product starts the run at all. The generated worker and chart values do. Without the job
  and without the CronJob a product looks like one that turned maintenance off, and no alert fires.

## Consequences
A crate that adds an expiring table adds it to its `purges` and to the table list of the check. A product merges
one list per crate, so a crate that it adopts later needs one more line, and the check names that line.

A retention period belongs to the crate. A product changes it by dropping the entry with `without` and adding its
own. Failed jobs pile up until somebody repairs or deletes them.

## History
- 2026-12-13: accepted.
