# Changelog

All notable changes to `baukit-ops` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

## [0.53.0] - 2026-12-29

### Added

- `repair_invalid_indexes` rebuilds the indexes of the current schema that an interrupted `CREATE INDEX CONCURRENTLY` left invalid, and drops what an interrupted `REINDEX CONCURRENTLY` left. It leaves an index alone while another session builds it, and fails with the names of the indexes that stay invalid.

### Changed

- The admin routes for failed jobs and key rotation, and a change that the audit log could not record, write one ERROR line, `request answered as unavailable` with the cause. The lines `failed-job requeue failed`, `key rotation request failed` and `operator change not audited; nothing changed` are gone.

### Fixed

- `audited_rotate_keys_router` and `audited_log_level_router` send `Retry-After: 5` with `503 audit_unavailable`. The header was missing.
- The log line `purge failed` shows the SQLSTATE, table and constraint of a database error instead of its message, which can hold values of a row.
- The maintenance job logs why it could not read its payload or enqueue the next slot. Before, only the code was left.
- The log level, key rotation and job admin routers send `WWW-Authenticate: Bearer` with a 401.

## [0.52.0] - 2026-12-25

### Changed

- `last_error` of the maintenance job is a code, such as `purge_incomplete` or `next_slot_not_enqueued`, and the job runner logs it.

### Fixed

- A maintenance run goes on when PostgreSQL stops answering. A purge batch that takes longer than 15 minutes fails its purge, and the run continues with the next table. Before, a dropped connection stopped the run until the process restarted.

## [0.51.4] - 2026-12-23

### Fixed

- A connection of a pool from `pool_options` that returns with a statement in flight, because a timeout or a disconnected client dropped the query, closes when the database does not answer within `statement_timeout` plus 5 seconds, 34 seconds by default and 605 in the generated worker. Before, the pool waited without a limit. sqlx sets no TCP keepalive, so a connection that the network dropped after the server had received the query kept its place until the process restarted. The options set `after_release` for this, and a callback of your own replaces it. A connection that the network drops after its last answer has no such limit, because sqlx's own ping before the return waits until TCP gives up. Neither has one whose statement is larger than the socket's send buffer.

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

- Startup PostgreSQL connect retries that fail within the first 2 s (`STARTUP_GRACE`) log at DEBUG instead of WARN; later ones stay WARN. A success after retries logs one INFO line "connected after retries" with the fields `attempts` and `elapsed_s`.

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

- `MaintenanceReport::findings` sums the problems the purges found, and `PurgedTable::findings` has them by table. A `purge` binary should exit with an error when there are any, because nothing scrapes it. `MaintenanceJob` still succeeds, because a retry finds the same ones. Breaking for code that builds a `PurgedTable` literal: add `findings`.
- Fix: the log line `purge failed` has the whole error chain. Before, a purge of the audit log without the right to delete said only `audit store failed` and not `permission denied`.

## [0.46.0] - 2026-12-14

- The feature `maintenance` adds `Maintenance`, which runs every purge of a product in batches and goes on after a failed one, and `MaintenanceJob`, which runs it daily in a worker. It exports `maintenance_deleted_rows_total` and `maintenance_purges_total`.

## [0.45.0] - 2026-12-13

### Added

- The `data-keys` feature adds `keys_admin::rotate_keys_router`, which serves
  `POST /admin/keys/rotate` on the operations listener. The body names a ring of managed data keys.
  A second call while a rotation runs changes nothing and says so. `audited_rotate_keys_router` takes a
  `baukit_audit::AuditEvents` and records a `config_changed` event with the key `rotate_keys:<ring>` first.
  When the record fails, the route answers 503 and requests nothing.
- `refresh_credentials` gives a running PostgreSQL pool new connect options after a credential
  rotation. Run it in a `TaskSupervisor`. It reports a heartbeat as loop `database_credentials`.
- `connect_options`, `connect_with_backoff` and `connect_for_migrations` read the login from
  `DatabaseConfig::credentials` and refuse a client certificate whose key does not belong to it.
- A client certificate for the database reports its lifetime as `credential_issued_timestamp_seconds`
  and `credential_expiry_timestamp_seconds`.

- `BackgroundProbe` keeps the results of a probe that runs in a background loop. `first_success()` is a
  readiness check that stays green after the first success, and `latest()` one with the last result.

### Changed

- `connect_for_migrations` acts as the owner of the database when that is another role and the login is
  a member of it. Objects that a migration creates then belong to the owner role and not to the login.
  A superuser and a login that owns the database itself see no change.
- Breaking: `log_level_router`, `audited_log_level_router` and `requeue_failed_jobs_router` take the
  admin token as a `LiveSecret` and read it on every request. A reload replaces the token without a
  restart. Wrap a token that never changes in `LiveSecret::fixed`.

### Fixed

- `connect_for_migrations` sends `statement_timeout=0` and `idle_in_transaction_session_timeout=0`. It
  sent neither, so a timeout set on the role or the database still cancelled a long migration step.

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

## [0.42.0] - 2026-12-11

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

- `log_level::audited_log_level_router` takes a `baukit_audit::AuditEvents` and records one `config_changed` event (key `log_level`, actor `ops-admin-token`) before it changes the filter. When the record fails, the filter stays and the route answers 503 `audit_unavailable`. `log_level_router` keeps its signature and records nothing. The `log-level` feature now pulls in `baukit-audit` without default features.
- New `log-level` feature with `log_level::log_level_router`. It serves `PUT /ops/log-level` on the operations listener: a bearer admin token, a body of at most 1 KiB naming `filter` directives and an optional `ttlSeconds` (default 300, at most 3600). The directives go on top of the configured filter and revert when the TTL ends or the next `PUT` replaces them. The change is logged once at INFO with the principal and filter, never the token.
- `OpsRouter::with_exemplars` serves `/metrics` as OpenMetrics with `trace_id` exemplars on the duration histogram buckets when the scraper sends `Accept: application/openmetrics-text`. Other scrapers still get the Prometheus text format.
- The `jobs_admin` bearer check moved to a shared private module; its behaviour is unchanged.

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

- Zero registration uses `increment(0)` and runs on every construction, with no process-wide guard.

- Add the `readiness_check_status{check}` gauge and a `warn` line per failed readiness check, with the error text at `debug`. `tracing` is no longer optional.

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: `ReadinessCheck::check` and `FailedJobRequeue::requeue_failed` return `impl Future + Send`. `ReadinessFuture` and `jobs_admin::RequeueFuture` are removed. `requeue_failed_jobs_router<R: FailedJobRequeue>` takes `Arc<R>` instead of `Arc<dyn FailedJobRequeue>`. See `docs/migrations/generic-ports.md`.

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

- `connect_with_backoff` and `connect_for_migrations` retry transient PostgreSQL connect errors within a startup budget and fail fast on auth and configuration errors. `is_transient_connect_error` exposes the classification. `StartupError` and `RetryAttempt` are re-exported from `baukit_resilience::startup`.
- `connect_pool` and `connect_pool_lazy` build a pool from `baukit_config::DatabaseConfig`, with its size, acquire timeout and lifetimes, and send `statement_timeout`, `lock_timeout` and `idle_in_transaction_session_timeout` as startup parameters. `pool_options` and `connect_options` return the two halves.
- New `jobs` feature with `jobs_admin::requeue_failed_jobs_router`, which serves `POST /admin/jobs/requeue` (`REQUEUE_PATH`) for the ops listener. Every request needs a bearer token matching the configured admin token; a missing or wrong token gets `401`. A store error answers `503` with `Retry-After: 5`.

## [0.31.0] - 2026-11-26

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

## [0.6.0] - 2026-10-02

## [0.5.2] - 2026-09-30

## [0.5.1] - 2026-09-29

## [0.5.0] - 2026-09-28

## [0.4.0] - 2026-09-12

## [0.3.0] - 2026-09-04

## [0.2.1] - 2026-09-03

## [0.2.0] - 2026-09-03

## [0.1.2] - 2026-09-01

## [0.1.1] - 2026-09-01

## [0.1.0] - 2026-08-25

### Added

- First public release of `baukit-ops`.
