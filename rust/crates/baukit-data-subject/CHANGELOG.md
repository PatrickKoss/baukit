# Changelog

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

### Changed

- The OpenAPI document states the length and the pattern of `action` in `GET /me/activity`, and the pattern of `cursor` in the result of an archive request. The server answers as before. Run `make openapi` and `make openapi-client`.

## [0.54.0] - 2026-12-31

### Breaking

- `PostgresConsentStore::record` fails outside `with_write_fence` and `with_system_writes`, so consent routes mounted outside the write fence answer 500.

### Added

- `activity_archive_routes`, `ActivityArchiveService` and `ActivityArchiveOpenApi` let an account request archived activity, check the request state and read the result for 7 days.
- `lock_consents` holds back the consent writes of an account until your transaction ends. `try_lock_consents` returns `false` instead of waiting.

## [0.53.0] - 2026-12-29

### Added

- `GET /me/activity` in `activity::activity_routes`, behind the new default feature `activity`: a signed-in user reads the activity feed of the own account, filtered by period, action, credential and object, or with `via=session` by what the user did without a token or an agent. Only a session may read it. `ActivityLabels` names tokens, agents and objects when the feed is read, and `PostgresCredentialLabels` does it for `api_tokens` and `client_grants`. `ActivityOpenApi` documents the route.
- `consent::withdraw_and_erase_consents` records a withdrawal for each active consent of an account and then deletes its records. The audit log can so prove the consent for 3 more years. Call it in the erasure transaction in place of `erase_consents`.

### Changed

- The audit entry of a withdrawal says when the consent was given.
- The routes for the activity feed and for consents write one ERROR line for a store that is down, `request answered as unavailable` with the cause. The lines `activity feed unavailable` and `consent store unavailable` are gone.

### Fixed

- The log lines of a failed store show the SQLSTATE, table and constraint of a database error instead of its message, which can hold values of a row.
- The worker logs why the erasure store or the audit log failed, and the kind of error of a payload that does not parse. Before, only `execution_unavailable` or the code of the payload was left.

## [0.52.0] - 2026-12-25

### Changed

- `last_error` of a data subject job is a code, such as `execution_unavailable` in place of `data subject execution unavailable`, and the job runner logs it.

### Fixed

- Cancelling the job of an export or an erasure fails its operation with `data_subject_operation_failed`. Before, the operation stayed `pending` for ever, a request with the same idempotency key got it back, no purge removed it, and the job kept the subjects of the request. The fix is the new migration `0005_data_subject_cancelled_job.sql` (`POSTGRES_CANCELLED_JOB_MIGRATION_SQL`), which products copy into their own migrations. It also fails operations that are stuck already.
- A worker no longer waits for a data subject operation when it ends the expired last attempt of its job. While that attempt still worked, every claim waited for it, up to the time limit of a database answer, so jobs of all types stood still. When the clocks of the two workers differed, PostgreSQL could also end one of them with a deadlock error. The claim now ends the job and its operation at once, and the attempt writes no result. During a rolling update it leaves a job alone while a worker of an earlier release holds the operation, and a later claim ends it. The fix is the new migration `0004_data_subject_expired_attempt.sql` (`POSTGRES_EXPIRED_ATTEMPT_MIGRATION_SQL`), which products copy into their own migrations.
- Ending a data subject job while an attempt still works on it can no longer deadlock. The attempt locked its operation first and its job last, and a failure or a cancellation locked them the other way round. When the last attempt completed just as the worker gave up on it at the job timeout, PostgreSQL ended one of the two. When it ended the failure, the operation stayed `pending` until a claim found the expired lease. The attempt now completes its job before it writes to the operation, and the failure or cancellation no longer waits for the work of the attempt.
- A data subject job whose `operationId` is not a UUID can end as failed. Before, its failure update returned an error, and once its lease had expired so did every later claim. The same migration contains this fix.
- `InMemoryConsentStore` records `recorded_at` to the microsecond, as `PostgresConsentStore` does. `tests/adapter_vs_fake.rs` holds both stores equal on generated command streams.
- An export or an erasure no longer fails an attempt because the worker's clock is behind the clock of PostgreSQL. The operation starts at the database's time and ended at the worker's time, and a receipt that ends before it starts cannot be signed. The attempt rolled back and ran again, and with clocks more than a few seconds apart the operation used up its attempts and failed. Such an operation now ends at the time it started.
- An export or an erasure may take longer than one lease of its job. Before, the renewal of the lease waited for the operation, so the job lost its lease, rolled back and ran again until its attempts were used up.

## [0.51.4] - 2026-12-23

### Fixed

- A data subject operation fails its attempt, and the worker retries it, when `DataSubjectProduct`, `DataSubjectExportProduct` or the audit sink ended the lent transaction and returned `Ok`, also with `COMMIT` or `ROLLBACK` as SQL text. Before, an erasure got a signed receipt although the rows were still there, an export could stay pending forever, and a request was accepted without its locks. `PostgresConsentStore::record` checks after every change, so a failed call stores no change. The exception is a hook that sent `COMMIT`: what was written before it stays stored, and only the wrong success is prevented.
- `PostgresConsentStore::record` fails when the audit sink returned `Ok` after a failed database statement. Before, it reported the decision as saved although PostgreSQL had rolled it back, so a withdrawn consent stayed granted.
- A consent decision of a request that ends after the erasure of its profile is refused when the request runs inside `baukit_erasure::with_write_fence`.
- A decimal with 16 or 17 digits keeps its exact value when an exported document is read. Before, a build without `baukit-test` could read it one step off.

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

- Breaking: `DataSubjectError::Unavailable` is new. When PostgreSQL is down, has no free connection or refuses writes after a failover, the routes answer `503 unavailable` with `Retry-After: 5` and `x-baukit-unavailable-scope: service`. They answered `500 internal` before.
- A data subject erasure locks all authentication subjects of an account in the order of `PostgresErasureStore::lock_subjects` before it erases the first one, so it cannot deadlock with a profile erasure of the same account.

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

- Fix: the purge of expired export parts keeps its batch size. PostgreSQL could run the limited `SELECT` inside `IN (...)` once per row, and one batch then deleted every expired part.

## [0.46.0] - 2026-12-14

- A failed query logs the database error as `data subject storage failed` at `warn`, and a failed job query as `data subject job storage failed`. The cause was dropped before. The text has the SQLSTATE and the constraint, never a value of a row.
- `purges` lists the purges of finished operations and expired export parts for the maintenance run. A pending operation stays.
- `consent_permits` and `consent_permitted_subjects` check the consent for a purpose on the caller's connection or transaction, so a product needs no SQL on `consent_records`.

## [0.45.0] - 2026-12-13

- Breaking: `ValidationError::IdentifierNul` is new. An identifier with a NUL character answers 422 `request_invalid`. Before, it reached the product's database lookup, which failed.

## [0.44.0] - 2026-12-12

- `ConsentService<S, C = SystemClock>` holds the clock its HTTP routes record decisions at. `ConsentService::with_clock` sets another one, `consent_routes_with_clock` and `record_global_privacy_control_with_clock` mount it. `ConsentService::new`, `consent_routes` and `record_global_privacy_control` keep the system clock and their signatures.

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

- Breaking: `DataSubjectConfig`, `PostgresDataSubjectStore`, `DataSubjectHandler` and the router state gain a clock type parameter; purge deadlines, worker leases and identity deletion read the erasure store's clock instead of SQL `now()`. See `docs/migrations/clock-and-rng-ports.md`.

## [0.42.0] - 2026-12-11

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

- Add export format version 1 for data portability (GDPR Art. 20, Data Act switching). `PortableExport` and `PortableCategory` build a document that always matches the JSON Schema in `schema/export-v1.schema.json`, exposed as `EXPORT_SCHEMA`, with `EXPORT_FORMAT` and `EXPORT_FORMAT_VERSION`. `PortableExport::parse` reads one back and rejects other versions. `consent::ConsentRecordDto` is now public so a product can put consent history into its export.

## [0.37.0] - 2026-12-03

- Add the `consent` module and feature (on by default): an append-only consent record per account and purpose with the policy version, the source and the time of every grant and withdrawal (GDPR Art. 7(1)). `ConsentPolicy` reads the purposes, the exempt purposes and the purposes a `Sec-GPC: 1` request opts out of from configuration. `PostgresConsentStore` writes `consent_records` (migration `CONSENT_MIGRATION_SQL`) and appends a `consent_changed` audit entry in the same transaction. `consent_routes` serves `GET /me/consents`, `GET /me/consents/history` and `PUT /me/consents/{purpose}` for the caller, `record_global_privacy_control` records the GPC opt-out on any authenticated route, and `erase_consents` deletes an account's rows from the erasure transaction.
- `DataSubjectConfig`, `PostgresDataSubjectStore`, `DataSubjectHandler` and the router take a third type parameter `A` from the erasure service. A completed export records one `data_exported` entry per exported subject, in the transaction that stores the signed result. Set it with `ErasureService::with_audit_events` before building the config.

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

- Zero registration uses `increment(0)` and runs on every construction, with no process-wide guard. A test recorder installed after the first construction now sees the zero series too.

- Add `data_subject_requests_total{kind,outcome}` with a `data subject request` span and an intake log line. Every `PostgresDataSubjectStore::new` registers every pair at zero.

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: `DataSubjectProduct` and `DataSubjectExportProduct` return `impl Future + Send`, and `DataSubjectFuture` is removed. `DataSubjectConfig<D, X = NoExport>`, `PostgresDataSubjectStore<D, X>` and `DataSubjectHandler<P, D, X>` are generic, `with_export` returns a config of the new export type, and `authenticated_routes` and `DataSubjectHandler::new` take `Arc<P>` instead of `Arc<dyn DataSubjectProduct>`. New uninhabited `NoExport`. See `docs/migrations/generic-ports.md`.

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

## [0.31.0] - 2026-11-26

### Changed

- `ReceiptPayload` rejects unknown top-level fields, so a field added outside the signature check fails as `Payload`. See [docs/migrations/boundary-hardening.md](../../../docs/migrations/boundary-hardening.md).
- Breaking: `authorize` accepts only client-credentials tokens whose `sub` is the client id (or `<client>@clients`) and that carry no user grants. Keycloak service accounts need a hardcoded `sub` mapper.
- `purge_expired` never deletes a pending operation or its job.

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

- BREAKING: chrono is replaced by jiff 1.0. `DataSubjectConfig::export_retention`, `operation_retention` and `identity_deletion_timeout` are `jiff::SignedDuration`. Operation and export `created_at` and `completed_at` are `jiff::Timestamp`, `retain_until` is `jiff::civil::Date`, and `purge_expired` takes a `jiff::Timestamp`. See the type mapping in `cli/CHANGELOG.md`.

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

- Apply job migration 0004 in PostgreSQL fixtures for the store's new key columns.

## [0.10.32] - 2026-10-21

- Run the shared service conformance check against the PostgreSQL fixture
  product with erasure only and with exports, using real authentication and jobs.

- Add opt-in exports through `DataSubjectExportProduct`, using the existing
  acceptance, operation store and lease-aware worker.
- Store bounded JSON parts and their signed digests atomically. Reject oversized
  records with `data_subject_export_record_too_large` and no receipt.
- Add scope-isolated export status and download routes, seven-day default part
  retention and bounded part purge independent of operation retention.
- Add the exports migration with completed-export ownership constraints and
  exact byte and digest checks. Products manage table access through their own grants.

- Add the default `server` feature with PostgreSQL operations, authenticated
  erasure routes, public discovery, transactional jobs and signed results.
- Resolve lookup identifiers during acceptance and queue only internal subject
  IDs. Apply profile-erasure fences and identity retention during execution.
- Add bounded operation purge and safe terminal job-failure reconciliation.
- Wait for configured identity deletion before signing a completed receipt;
  provider failures leave the data subject operation failed without a receipt.
- Back off identity checks to 60 seconds and fail without a receipt when the
  configured wait expires, by default after 24 hours. Make discovery publicly
  cacheable for five minutes.

- Add data subject v1 contract types, request validation and normalization,
  Ed25519 DSSE receipt signing and verification, and independent receipt fixtures.
