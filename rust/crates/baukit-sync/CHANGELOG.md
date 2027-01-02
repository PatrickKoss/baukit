# Changelog

All notable changes to `baukit-sync` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

### Added

- `SyncTrace::commit_writes`, `SyncTrace::committed_writes` and `RevisionWrite` trace a transaction that takes several revisions as one `WriteRevs` line.

## [0.54.0] - 2026-12-31

### Changed

- `next_revision` and `current_revision_for_update` take a `&mut PgConnection`, so a port that lends only its connection can call them. A `&mut Transaction` still works.

## [0.53.0] - 2026-12-29

### Fixed

- The database errors of `next_revision`, `ensure_owner`, `current_revision`, `current_revision_for_update` and `purge_horizon`, and the log lines of their spans, hold no value of a row. The variant, SQLSTATE, table and constraint stay.

## [0.52.0] - 2026-12-25

### Breaking

- `purge::guard_pull_cursor` is gone. Call `pull::open_pull_window`, which was already in 0.51. `docs/migrations/sync-pull-window.md` shows both calls.

### Changed

- The SyncPull trace spec requires one `ReadRow` line per returned row, in key order, before the next `ReadTable`, `Finish` or `Abort`.
- The documentation asks for the owner in every unique key of a synced table. A global key shows an account which IDs another account uses.
- The documentation of `TombstoneTable` asks the `SELECT` to compare the cutoff with a time that the server set. With the time of the client, a deletion from a device that was offline for longer than the retention is purged at once.

### Fixed

- The SQL examples in the README raise `updated_at` above the row's old time instead of setting it to `now()`. After the server's clock went back, a client that compares `updated_at` skipped such a change.

## [0.51.4] - 2026-12-23

### Changed

- `SyncTrace` reports a write that SyncPull cannot describe, and an owner whose trace stops, with `baukit_trace::report_lost_events`. Before, they were `tracing` errors that `trace-e2e.sh` did not notice.

### Fixed

- `SyncTrace` accepts row ids in any order. Before, an owner's trace stopped when two requests created rows at once and the higher id committed first. Only the two rows of one write still have to be numbered in id order.
- `SyncTrace::commit_write` fails when the product's writes hid a failed statement or ended the transaction through sqlx. Before, it reported success and logged the write although PostgreSQL had rolled it back. It costs one more round trip. `ROLLBACK` as SQL text stays unnoticed.

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

- `SyncTrace::pull_failed(owner)` writes the SyncPull `Abort` line for a pull that fails after `Begin`, such as
  when PostgreSQL fails over between the guard and the items query. The SyncPull model gains the `Abort` action.
  Before, the retried pull's second `Begin` failed trace validation.

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

- **Breaking:** a push request holds its timestamp as `hlc::ClientTimestamp`. `ClientTimestamp::accept` refuses one
  too far ahead of the server clock and is the only way from it to `hlc::HlcTimestamp`, the type that orders,
  binds to a `BIGINT` column and serializes. `validate_client_timestamp`, `decode` and `compare` are gone, and
  `HybridLogicalClock::now` and `observe` return `HlcTimestamp`. See `docs/migrations/client-timestamps.md`.
- `HlcError::code` returns the wire code of an error, the same as `HybridLogicalClockError` in
  `@baukit/sync-client`.

### Fixed

- Breaking: the sync pull pass answers `resync_required` to a `(revision, id)` cursor inside the horizon's own revision, so a device no longer keeps rows whose deletion it missed. When a page ended between tombstones of one revision and the purge removed the rest, the cursor stood at the horizon's revision and counted as up to date. `open_pull_window` now answers it with `resync_required`, and `PullWindow::pass_horizon` carries a rebuild through such a page. No field of the wire format changed, and clients and servers of 0.46 and 0.47 work together.
- New: `horizon::CursorPosition`, `check_pass_position`, `page_pass_horizon_at` and `PullCursor::position`. A product that calls `check_pass_cursor`, `check_pull_cursor` or `page_pass_horizon` itself with the revision of a `(revision, id)` cursor must move to these. With `open_pull_window` there is nothing to do.

## [0.46.0] - 2026-12-14

- `purge::tombstone_purges` lists the purge of each synced table for the maintenance run.

## [0.45.0] - 2026-12-13

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

- `memory::MemorySyncStore` (new feature `test-support`) keeps revision counters, purge horizons and synced tables in memory and pulls through the same window and merge code as PostgreSQL. `tests/adapter_vs_fake.rs` holds it equal to the reference schema, and it passes the pull-conformance helper.
- Tests: a model-based test drives writes, purges and paged pulls against PostgreSQL and writes SyncPull traces.
- Runtime assertions: the hybrid logical clock checks `sync.hlc.never_back` on every step, and `merge_pull_page` checks `sync.pull.cursor_never_regresses`. A failure increments `baukit_assertion_failures_total` and logs an error; it does not change the result.

## [0.42.0] - 2026-12-11

- `baukit-trace` is a required dependency without default features. Pull windows, table reads, page ends, writes, erasures and tombstone purges emit a `SyncPull` protocol span event in every build, with the isolation level, resync flag, limits and row counts as fields. Owner ids stay in the trace file. Rows read get no span event of their own; `ReadTable` carries the row count.

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

- Add `SyncTrace::commit_write`, which commits a write transaction and logs its `WriteOne`. With `trace-validation` it holds an in-process lock across the commit and the line, and `SyncTrace::open_pull_window` takes the same lock to log `Begin`, because the counter `UPDATE` does not conflict with the guard's `FOR KEY SHARE`. Nothing waits on a row lock while holding it: at `READ COMMITTED` the pull takes its guard first and reads `hi` again under the lock without a row lock, so a pull waiting on an erasure's `FOR UPDATE` no longer stalls every traced write of the process. At `REPEATABLE READ` the guard statement takes the snapshot `hi` comes from, so it still runs under the lock. The feature now pulls in `tokio` for that lock.
- Add `SyncTrace::erased`, which logs the new SyncPull `Erase` event: an account erasure deleted the owner's rows and raised its counter and horizon to one new revision. Call it inside the erasure transaction after locking the owner's `sync_revisions` row `FOR UPDATE`. `SyncPull.tla` gains the `Erase` action, and the model's verdicts are unchanged.
- Add `SyncTrace::for_client`, which returns the same trace with every pull line (`Begin`, `ReadTable`, `Finish`) naming the pulling device in `args.client`. Writes and purges carry no client and belong to every device of their owner. `SyncPullTrace.project` splits a trace by owner and client, so two devices of one owner check as two runs of the model's one client instead of one client whose cursor moves backwards. `tests/pull_trace.rs` gains `pull_two_devices`. Lines without a client keep their old projection, and the existing goldens keep their verdicts.

- Add `trace::SyncTrace`, which writes `models/SyncPull` trace lines from the pull, write and purge steps behind the `trace-validation` feature. It wraps `open_pull_window` and `purge_tombstones`, takes `table_read`, `page_served` and `committed_write` calls for the steps the product owns, and tags every line with the owner. The `trace-validation` feature now enables `sqlx-postgres` and an optional `baukit-trace` dependency. Without it `SyncTrace` only runs the wrapped steps. `tests/pull_trace.rs` uses the same emitter and gains a UUIDv7 run and runs at page sizes 3 and 50. `table_read` takes the query's `LIMIT` and every returned row, and logs `ReadTable` with the row count and one `ReadRow` per row; `SyncPull.tla` has a `PageSize` constant.

- Breaking: `open_pull_window` takes a fourth argument, the client's `horizonRevision`, and `PullWindow` has a `horizon` field. A rebuild from cursor zero used to stop at its second page whenever that page ended below the purge horizon: the guard answered `resync_required`, the client restarted at zero, and an owner with more than one page of rows older than the horizon never finished. A page below the horizon now returns `window.pass_horizon(&page.next)`, and `open_pull_window` accepts a cursor below the horizon while the value sent back still equals the owner's horizon. A purge during the pass still forces a restart. Add `horizon::check_pass_cursor`, `horizon::page_pass_horizon` and `PASS_HORIZON_FIELD`; `fixtures/sync/pull-pass-v1.json` holds the vectors `@baukit/sync-client` shares.

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

- Zero registration uses `increment(0)` and runs on every construction, with no process-wide guard.

- Add `sync_pull_rows_total`, `sync_push_mutations_total{outcome}` and `sync_conflicts_total{table}`. `merge_pull_page` counts pulled rows, the new `metrics::record_push_mutation` counts pushed mutations by `SyncTable` and `PushOutcome`, and `metrics::describe` registers the families at zero. `open_pull_window`, the purge functions and the revision functions run in spans.

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

## [0.31.0] - 2026-11-26

### Added

- `pull::open_pull_window`, `PullCursor` and `merge_pull_page` for pulls that lose no rows. See `docs/migrations/sync-pull-window.md`.
- `hlc::now_step`, `observe_step`, `validate_client_timestamp` and `HybridLogicalClock::with_max_drift_ms`.

### Changed

- Breaking: `observe` rejects remote timestamps more than 24 hours ahead. Corrupt persisted HLC state restarts at physical time. See `docs/migrations/hlc-drift-bound.md`.
- Breaking: `merge_pull_page` takes `limit: NonZeroUsize`. A zero limit returned an empty page with a drained cursor and skipped every row in the window. See `docs/migrations/sync-pull-window.md`.

## [0.30.6] - 2026-11-26

## [0.30.5] - 2026-11-26

## [0.30.4] - 2026-11-25

## [0.30.3] - 2026-11-24

## [0.30.2] - 2026-11-24

## [0.30.1] - 2026-11-24

## [0.30.0] - 2026-11-23

## [0.29.0] - 2026-11-23

- Require sqlx 0.9.1. sqlx-postgres 0.9.0 counted a transaction only after `BEGIN` returned, so a `begin()` future dropped mid-await left the server connection inside a transaction. The pool then handed that connection to the next borrower, whose statements ran inside it. 0.9.1 counts the transaction before sending `BEGIN`, and products resolve it through this crate's minimum.

## [0.28.8] - 2026-11-22

## [0.28.7] - 2026-11-22

## [0.28.6] - 2026-11-22

## [0.28.5] - 2026-11-22

## [0.28.4] - 2026-11-19

## [0.28.3] - 2026-11-19

## [0.28.2] - 2026-11-18

## [0.28.1] - 2026-11-18

## [0.28.0] - 2026-11-17

- BREAKING: chrono is replaced by jiff 1.0. `purge_tombstones` and the other `purge` functions take a `jiff::Timestamp` cutoff. The `sqlx-postgres` feature pulls in `jiff` and `jiff-sqlx` instead of `chrono`. See the type mapping in `cli/CHANGELOG.md`.

## [0.27.4] - 2026-11-17

## [0.27.3] - 2026-11-17

## [0.27.2] - 2026-11-17

## [0.27.1] - 2026-11-17

## [0.27.0] - 2026-11-17

## [0.26.7] - 2026-11-17

## [0.26.6] - 2026-11-17

## [0.26.5] - 2026-11-17

## [0.26.4] - 2026-11-16

## [0.26.3] - 2026-11-16

## [0.26.2] - 2026-11-16

## [0.26.1] - 2026-11-16

## [0.26.0] - 2026-11-16

## [0.25.2] - 2026-11-13

## [0.25.1] - 2026-11-13

## [0.25.0] - 2026-11-13

## [0.24.0] - 2026-11-12

## [0.23.0] - 2026-11-12

## [0.22.0] - 2026-11-11

## [0.21.0] - 2026-11-10

## [0.20.0] - 2026-11-10

## [0.19.2] - 2026-11-08

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

- Breaking, security: `purge_tombstone_batch` deletes `(id, owner_id)` pairs. `TombstoneTable.delete` now gets the ids as `$1` and the owners as `$2`, for example `DELETE FROM record USING UNNEST($1::uuid[], $2::uuid[]) AS purged (id, owner_id) WHERE record.id = purged.id AND record.owner_id = purged.owner_id`. Before, a tombstone purge deleted every owner's row with the purged id. Keep the owner in the key of every syncable table.

## [0.18.3] - 2026-11-07

## [0.18.2] - 2026-11-06

## [0.18.1] - 2026-11-05

## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

## [0.15.0] - 2026-11-02

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

## [0.13.0] - 2026-10-31

## [0.12.2] - 2026-10-31

## [0.12.1] - 2026-10-31

## [0.12.0] - 2026-10-30

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

## [0.11.0] - 2026-10-22

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

## [0.10.28] - 2026-10-14

## [0.10.27] - 2026-10-14

## [0.10.26] - 2026-10-13

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

## [0.10.23] - 2026-10-12

## [0.10.22] - 2026-10-12

## [0.10.21] - 2026-10-12

## [0.10.20] - 2026-10-12

## [0.10.19] - 2026-10-11

## [0.10.18] - 2026-10-11

## [0.10.17] - 2026-10-11

## [0.10.16] - 2026-10-11

## [0.10.15] - 2026-10-11

## [0.10.14] - 2026-10-11

## [0.10.13] - 2026-10-10

## [0.10.12] - 2026-10-10

## [0.10.11] - 2026-10-10

## [0.10.10] - 2026-10-10

## [0.10.9] - 2026-10-10

## [0.10.8] - 2026-10-09

## [0.10.7] - 2026-10-09

## [0.10.6] - 2026-10-09

## [0.10.5] - 2026-10-08

## [0.10.4] - 2026-10-08

## [0.10.3] - 2026-10-08

## [0.10.2] - 2026-10-08

## [0.10.1] - 2026-10-08

## [0.10.0] - 2026-10-08

## [0.9.0] - 2026-10-07

## [0.8.0] - 2026-10-07

## [0.7.4] - 2026-10-06

## [0.7.3] - 2026-10-05

## [0.7.2] - 2026-10-04

## [0.7.1] - 2026-10-04

## [0.7.0] - 2026-10-04

### Changed

- Use caret requirements for third-party Rust dependencies so products can take compatible
  updates. Keep Baukit crate versions exact.

### Fixed

- Select aws-lc-rs for sqlx TLS so rustls has one crypto provider. Products
  must use sqlx `tls-rustls-aws-lc-rs` instead of `tls-rustls`, including dev
  dependencies, and disable the `ring` default in testcontainers and
  testcontainers-modules.

## [0.6.0] - 2026-10-02

## [0.5.2] - 2026-09-30

## [0.5.1] - 2026-09-29

## [0.5.0] - 2026-09-28

### Added

- Add the `sqlx-postgres` feature. It carries every SQLx helper, so a crate that only needs the
  hybrid logical clock no longer compiles SQLx, `chrono`, or `uuid`.
- Add `horizon::check_pull_cursor`, `PullCursorError`, and the `resync_required` wire constants
  (`RESYNC_REQUIRED_STATUS`, `RESYNC_REQUIRED_CODE`, `HORIZON_REVISION_DETAIL`,
  `FULL_RESYNC_CURSOR`). These need no feature. `HORIZON_REVISION_DETAIL` is the camelCase
  `horizonRevision`, so the stale-cursor detail is `details.horizonRevision` on the wire.
- Add `purge::TombstoneTable`, `purge_tombstone_batch`, `purge_tombstones`, `purge_horizon`, and
  `guard_pull_cursor`. A batch deletes at most the caller's limit of expired tombstones and raises
  each affected owner's horizon in the same transaction, never lowering it. It skips owners whose
  revision counter row is locked instead of waiting. The pull guard locks the counter row with
  `FOR KEY SHARE`, so a purge for that owner cannot commit while the pull transaction is open.
- Add the reference migration `migrations/0002_baukit_sync_purge_horizons.sql` and
  `POSTGRES_PURGE_HORIZONS_MIGRATION_SQL` for the `sync_purge_horizons` table.

### Breaking

- `next_revision`, `ensure_owner`, `current_revision`, and `current_revision_for_update` now need
  `features = ["sqlx-postgres"]`. `chrono`, `sqlx`, and `uuid` are optional dependencies.
- The purge helpers need `sync_purge_horizons`. Its foreign key references `sync_revisions`, so a
  migration that drops `sync_revisions` must drop `sync_purge_horizons` first.

## [0.4.0] - 2026-09-12

## [0.3.0] - 2026-09-04

### Added

- Added a cross-runtime hybrid logical clock with JavaScript-safe encoding, state restoration,
  remote observation, logical rollover, and shared Rust and TypeScript fixtures.

## [0.2.1] - 2026-09-03

## [0.2.0] - 2026-09-03

## [0.1.2] - 2026-09-01

## [0.1.1] - 2026-09-01

## [0.1.0] - 2026-08-25

### Added

- First public release of `baukit-sync`.
