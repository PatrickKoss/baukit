# Changelog

## [Unreleased]

## [0.56.0] - 2027-01-02

### Added

- `SystemWrites` wraps a `JobHandler`, so each of its jobs runs in `with_system_writes`.

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

### Breaking

- `begin_fenced_write` and `try_begin_fenced_write` fail with `ErasureError::NoWriteFence` outside `with_write_fence`. Jobs, seeds and tests open a scope with `with_system_writes`.

## [0.53.0] - 2026-12-29

### Added

- The feature `activity` adds `FeedAuditEvents` and `with_security_feed`. They copy sign-ins, tokens, client grants and reads by support into the activity feed of the account, in the transaction of the audit entry. A copy after an erasure is not written, so the feed does not come back.
- `FeedAuditEvents` implements `TransactionalAuditEvents::begin`, a new method with a default. It takes the subject lock before the first row of a change. Begin a transaction that calls `record_in` with it or with `begin_fenced_write`. After a plain `pool.begin()` the write and an erasure can deadlock.

### Changed

- `with_write_fence` holds its future once. It held it twice, so a request with a large future used more stack in a debug build. It is a plain function that returns a future now, and calls to it stay the same.

### Fixed

- The log line `a hook left a transaction that cannot commit` shows the SQLSTATE of a database error instead of its message, which can hold values of a row.
- `is_profile_erased` finds `ErasureError::ProfileErased` behind the error of a store.
- The identity worker logs the cause when it cannot reach the database, read its payload, or write the job, the receipt or the commit. Before, only the code was left.
- The warnings of a failed inline identity deletion name the cause, without values of a row.

## [0.52.0] - 2026-12-25

### Breaking

- An idempotency key belongs to its subject. A key that another account already used behaves like an unused one. Before, it answered with a conflict, and the request waited for the other account's erasure. `ErasureError::Conflict` is gone.
- Copy the migrations `0008_erasure_subject_key_index.sql` (`POSTGRES_SUBJECT_KEY_INDEX_MIGRATION_SQL`, runs outside a transaction) and `0009_erasure_subject_keys.sql` (`POSTGRES_SUBJECT_KEYS_MIGRATION_SQL`), and apply both before the new binary starts. The binaries of the release before keep working. `0009` stops when the index of `0008` is missing or invalid, and its error says how to build the index again.
- The error code `erasure_idempotency_conflict` no longer exists. For an `ErasureStore` of your own: `lock_key` takes the `subject` before the `key`, `KeyReceipt::same_subject` is gone, and `receipt_for_key` and `peek_receipt_for_key` return only a receipt of the subject that asks. `kernel::ReplayDecision` and `kernel::replay_decision` are gone.

### Changed

- `last_error` of the identity deletion job is a code, such as `identity_deletion_rejected` or `identity_provider_mismatch`, and the job runner logs it. The text of a cancelled job comes from the migration and stays as it is, so the log has `unclassified` for it.

### Added

- `try_begin_fenced_write_or(fallback)` begins a fenced write like `try_begin_fenced_write`, and uses the fence `fallback` outside `with_write_fence`.
- `PostgresErasureStore::lock_and_find_erased(connection, subjects, known_at)` locks several subjects in one order and returns an `ErasedSubject` for each one that was ever erased. `outdated` tells whether the information is from before the erasure.

## [0.51.4] - 2026-12-23

### Fixed

- An erasure fails when `ProductErasure` or the audit sink ended its transaction and returned `Ok`, for example through a nested sqlx `begin` that a timeout dropped or with `ROLLBACK` as SQL text, or when it hid a failed statement. Before, the erasure was recorded as completed although PostgreSQL had rolled the deletion back. The failed erasure records no completion, and the same request can run again. When the product sent `COMMIT`, the rows it deleted before are gone and only the wrong success is prevented. `CassetteErasure` keeps the cassettes in that case. A custom `ErasureStore` whose unit of work can end early overrides the new method `ErasureStore::require_open(work, hook)`, where `hook: &'static str` names the product call for a log. A unit of work built with `PgUnitOfWork::new` is marked at the first check, so an earlier `ROLLBACK` as SQL text stays unnoticed there.
- Consent decisions, suite links and entitlement rows of a request that ends after the erasure of its profile are no longer stored when the request runs inside `with_write_fence`. Put it around every authenticated route, as [the privacy guide](https://github.com/PatrickKoss/baukit/blob/main/docs/guide/privacy.md#guard-every-request) shows. Without it these writes are not fenced. The database user of the erasure store's pool needs write rights on those tables. Do not call `PostgresConsentStore::record` or a suite link function inside an open fenced write: the inner call waits for the outer one until `lock_timeout`, and a warning in the log names it.
- Cancelling an identity deletion job ends the job and its operation as `failed`, and `requeue_failed` repairs both. Before, the operation stayed `pending` for ever with no job. A running attempt that deletes the account still completes the operation. Copy the migration `0007_erasure_cancelled_job.sql` (`POSTGRES_CANCELLED_JOB_MIGRATION_SQL`), which also repairs operations that are already stuck. An operation whose cancelled job was already purged ends `failed` with nothing to requeue.

### Added

- `try_begin_fenced_write`, `PostgresErasureStore::lock_and_check_erased` and `From<ErasureError> for ApiError`.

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

- Fix: the 401 `profile_erased` sends `WWW-Authenticate: Bearer` with the error `invalid_token`, as every other 401 does.
- `ProductErasure::further_subjects` names the other authentication subjects of an account, for example a linked login. `ErasureService::erase` locks them together with the erased subject, in one order for every erasure, and fences them in the same unit of work. The default names none. An erasure that wraps another one has to pass the call on. `CassetteErasure` does, and also deletes the cassettes of these subjects.
- A statement that PostgreSQL cancels at its `statement_timeout` answers `500 internal` again. Since 0.47.1 it answered `503` for the whole service, so one slow query opened the outage banner.
- `PostgresErasureStore::lock_subjects` and `fence_subject` do the same in a transaction of the product, such as an operator erasure. A product no longer copies the hash domain and the lock formula.
- Breaking: `ErasureError::SubjectsChanged` is new. It answers `503 unavailable` with `Retry-After: 1` when a further subject was linked while the erasure waited for its locks.
- Breaking: the `ErasureStore` port has `lock_subjects` and `fence_subject`.

## [0.47.1] - 2026-12-14

- `ErasureError` answers `503 unavailable` with `Retry-After: 5` and `x-baukit-unavailable-scope: service` when PostgreSQL is down, has no free connection or refuses writes after a failover. Before, the check for an erased profile answered `500 internal`, so in an outage every signed-in route looked like a bug and the outage banner stayed closed. Other failures, such as a constraint that refuses the product's own deletion, stay `500`.

## [0.47.0] - 2026-12-14

- Docs: `subject_hashes` sorts by key version and does not mark the hash under the active key. Compare with all of them.

## [0.46.0] - 2026-12-14

- Migration `0006_erasure_job_trigger.sql` (`POSTGRES_JOB_TRIGGER_MIGRATION_SQL`) creates the `erasure_job_failed` trigger again. `0003` and `0004` replace only its function, so a product that dropped the trigger kept failed deletions as `pending`.

## [0.45.0] - 2026-12-13

- Breaking: `KeycloakDeletionConfig::client_auth` replaces `client_secret` and takes any `baukit_auth::client_auth::ClientAuth` but `none`. The old field sent the secret in the form, which is `client_secret_post`. The probe returns `IdentityDeletionError::Permanent` when the realm's discovery document does not list the method. The `keycloak` feature enables `baukit-auth/client-auth`. See `docs/migrations/oauth-client-auth.md`.
- Breaking: subjects and idempotency keys are hashed with the managed keys of the ring `erasure_hashes`. `PostgresErasureStore::new(pool, keys)` and `MemoryErasureStore::new(jobs, keys)` take `ErasureHashKeys` and return the store without a `Result`. `ErasureHashKeys::rotation` makes the first key and rotates on request. `PostgresErasureStore::with_retired_keys` and `rehash_subjects` are gone, and `subject_hashes` replaces `subject_hash`. See `docs/migrations/managed-data-keys.md`.
- Breaking: migration `0005_erasure_hash_keys.sql` (`POSTGRES_HASH_KEYS_MIGRATION_SQL`), required. Fences and operations name their key, and a foreign key keeps it. The migration fails while a row hashed with the configured secret exists.
- Breaking: `ErasureError::HashKeys` reports hash keys that do not load. Every fence check, guarded write and receipt lookup returns it instead of a missing fence. `ErasureSnapshot` carries the key version of each row.
- The advisory locks on the subject and the idempotency key no longer depend on a key. Instances of this release and of an older one do not wait for each other.
- The `test-support` feature adds `test_support` with `started_hash_keys` and `started_memory_store`.
- Breaking: `ApiDeletionConfig::api_key` is a `LiveSecret`. The Clerk and WorkOS deleters read it for each request, so a rotated key needs no restart.
- A deletion that Clerk or WorkOS answers with a 401 is retryable instead of permanent. `kernel::deletion_status_outcome` returns `IdentityDeletionError::Retryable` and `kernel::deletion_answer` returns `DeletionAnswer::Retryable` for it, so a refused API key no longer fails the operation on the first attempt. A 403 stays permanent.

## [0.44.0] - 2026-12-12

- Breaking: `ErasureService` drives the saga through the new `ErasureStore` port, with an associated `UnitOfWork` that the receipt, fence, lock and job calls share. `ErasureService<D, A, S>` takes the store last and defaults it to `PostgresErasureStore`; `PostgresErasureService<D, A, C>` names the PostgreSQL service with a clock. `ProductErasure::erase` takes `&mut PgUnitOfWork` instead of `&mut PgConnection`; call `work.connection()` for the transaction. `ProductErasure<U>` and `DynProductErasure<U>` take the unit of work type. `IdentityDeletionHandler` is generic over the store.
- Breaking: completing a failed operation fails with `ErasureError::OperationFailed`, and the identity worker treats it as a permanent job error. A failed operation is one that no job will retry; requeueing its failed job reopens it.
- Migration `0004_erasure_operation_requeue.sql` (`POSTGRES_OPERATION_REQUEUE_MIGRATION_SQL`), required. `PostgresJobStore::requeue_failed` on an `identity.account.delete` job returns the failed operation to pending in the same transaction, so the worker can complete it. The migration also returns failed operations to pending whose job is already pending or running.
- Breaking: the `erasure_job_failed` trigger on `job_outbox` is required. It is the only writer of a failed operation, in the transaction that fails the job. The identity worker no longer fails the operation in its own statement, so a worker that dies before the job failure is recorded leaves the operation pending and the next attempt can complete it. A product that dropped the trigger recreates it with the statement in the README, because 0003 and 0004 replace only its function.
- `MemoryErasureStore::requeue_failed_at` requeues a failed job and reopens its operation in one step. The store also fails a pending operation whose identity job a lease sweep failed.
- `MemoryErasureStore`, `MemoryUnitOfWork` and `MemoryErasureService` (new feature `test-support`) keep the erasure rows in memory. `tests/adapter_vs_fake.rs` holds them equal to the PostgreSQL store on generated command streams.

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

- Breaking: `PostgresErasureStore`, `ErasureService` and `IdentityDeletionHandler` gain a clock type parameter that defaults to `SystemClock`. `PostgresErasureStore::with_clock` sets it, and fence, release and completion times come from it instead of SQL `now()`. See `docs/migrations/clock-and-rng-ports.md`.
- Tests: a model-based test drives logins, guarded writes, erase requests and identity worker attempts against PostgreSQL and writes ErasureSaga traces.
- Runtime assertions from `models/ErasureSaga`: completing an operation checks `erasure.saga.completed_means_erased` (the provider answer was deleted or missing account) and `erasure.saga.steps_forward` (the stored response is completed). A failure increments `baukit_assertion_failures_total` and logs an error; it does not change the result.

## [0.42.0] - 2026-12-11

- `baukit-trace` is a required dependency without default features. Each erasure saga step emits an `ErasureSaga` protocol span event in every build, with the job and operation states, the worker answer and the claim attempt as fields. Subjects stay in the trace file.

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

- With the `trace-validation` feature the store emits the ErasureSaga trace (`EraseLock`, `EraseProduct`, `EraseCommit`, `Inline`, `Claim`, `WorkerDelete`, `RequestGuarded`, `RequestRejected`) into `baukit_trace_events`, inside the transaction of each step. Attach it with `PostgresErasureStore::with_trace(ErasureTrace::from_env(..))`. `observe_deletion_status` classifies a provider answer like `kernel::deletion_status_outcome` and records it for the trace; the built-in deleters use it. Without the feature nothing changes.

- `ErasureService<D, A = NoAuditEvents>` takes a `baukit_audit::TransactionalAuditEvents` through `with_audit_events`. `erase` and the operator fence record one `subject_erased` entry in the transaction that writes the receipt, so a rolled-back erasure records nothing. A failed audit write fails the erasure with the new `ErasureError::Audit`.

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

- Zero registration uses `increment(0)` and runs on every construction, with no process-wide guard. A test recorder installed after the first construction now sees the zero series too.

- Add `erasure_steps_total{step,outcome}` with an `erasure step` span and log line per saga step. Every `PostgresErasureStore` registers every pair at zero.

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: `IdentityAccountDeleter` and `ProductErasure` return `impl Future + Send`, and `ErasureFuture` is removed. `IdentityRetention<D>`, `ErasureService<D>` and `IdentityDeletionHandler<D>` take the deleter as a type parameter, and `ErasureService::erase` takes `&P` for any `P: ProductErasure + ?Sized`. New `DynIdentityAccountDeleter` and `DynProductErasure` bridges for a choice made at runtime, and the uninhabited `NoAccountDeleter` for retain mode. See `docs/migrations/generic-ports.md`.

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

- Breaking: `IdentityDeletionError` gains `Unavailable { retry_after }`. An open `keycloak-admin` circuit or a saturated client maps to it, and the worker defers the job with `JobError::deferred` instead of consuming an attempt.
- The inline erasure path no longer holds `SELECT ... FOR UPDATE` across the identity provider call. It reserves the job through `run_after` (the inline timeout plus 5 s), calls the provider, then re-checks the job under a lock.
- The Keycloak admin client uses the destination name `keycloak-admin`.
- `ErasureService::preflight`, `erase` and `fence_as_operator_in_transaction` reject a subject that fails the 0.31.0 subject rule with the new `ErasureError::InvalidSubject`, before anything is written or queued. 0.31.0 queued it and the worker rejected it later.
- The identity deletion worker sets the operation to `failed` when it rejects a payload whose `operationId` is readable, without relying on the `erasure_job_failed` trigger. A payload without a readable `operationId` is logged and dead-lettered. See `docs/migrations/erasure-subject-rule.md`.
- The worker also sets the operation to `failed` on a permanent provider error and when a retryable error uses the last attempt. Operations reach a terminal state without the `erasure_job_failed` trigger. A final lease that expires without the handler returning still relies on the trigger.
- Migration `0003_erasure_operation_id_guard.sql` (`POSTGRES_OPERATION_ID_GUARD_MIGRATION_SQL`). It replaces `erasure_job_failed()` so a non-UUID `operationId` is skipped instead of raising, which used to abort the job's failure update and leave it running. Copy it after 0002.

## [0.31.0] - 2026-11-26

### Changed

- A `404` counts as deleted only when the provider body names a missing user (Clerk `resource_not_found`, WorkOS `entity_not_found`, Keycloak `User not found`). A bare `404` is now a permanent error.
- Keycloak accepts `http` only for loopback hosts with `allow_local_http`.
- Subjects that are empty, `.`, `..`, longer than 256 bytes or hold control characters are rejected before any request.

### Added

- `PostgresErasureStore::with_retired_keys` and `rehash_subjects` rotate `erasure_hash_key` without losing fences, receipts or idempotency keys. No schema change.
- `IdentityDeletion::probe` and `ErasureService::probe_identity_provider` for a startup readiness check.
- `PostgresErasureStore::begin_guarded_write`, `WriteFence`, `with_write_fence` and `begin_fenced_write` for product writes that an erasure cannot race.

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

- The Keycloak erasure tests run Keycloak 26.8.2 pinned by digest instead of 26.7.0.

## [0.28.0] - 2026-11-17

- BREAKING: chrono is replaced by jiff 1.0. `ErasureOutcome::completed_at` and the `authenticated_at` argument of `guard_subject` use `jiff::Timestamp`. See the type mapping in `cli/CHANGELOG.md`.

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

### Changed

- `KeycloakAccountDeleter`, `ClerkAccountDeleter` and `WorkOsAccountDeleter` send requests through a `baukit-egress` `GuardedClient` that reaches only the configured base URL's scheme, host and port. A destination the guard rejects is a permanent failure. The `reqwest` dependency is replaced by `baukit-egress`.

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

- Add `ErasureService::fence_as_operator_in_transaction` for authorized machine
  erasure with the same subject fence and identity retention policy.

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

- Add read-only `ErasureService::preflight` to validate requests, return stored receipts and check session fences before external erasure notifications. `erase` still repeats every check under its locks.
- Document that re-erasure needs `UPDATE (erased_at)` on `erasure_fences` for application roles with column privileges.

## [0.10.19] - 2026-10-11

- Breaking: pass a login time to fence checks and `ErasureService::erase`. A login after `erased_at` can re-onboard only after every erasure operation completes. Missing login times keep the permanent fence.
- Add `POSTGRES_REONBOARDING_MIGRATION_SQL`, to copy after 0001. Re-erasure updates the fence with the database clock; old idempotency keys keep their receipts.
- `erased_at DEFAULT now()` backfills existing fences with the migration time. Subjects erased before the upgrade can re-onboard with a login after the migration once every erasure operation completes. Their pre-erasure sessions stay fenced.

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

- Breaking: Require an explicit `IdentityRetention` in `ErasureService::new`. Add `Retain` for shared provider accounts. Complete product erasure and its receipt in one transaction without a provider call or identity deletion job.

## [0.10.5] - 2026-10-08

## [0.10.4] - 2026-10-08

## [0.10.3] - 2026-10-08

## [0.10.2] - 2026-10-08

## [0.10.1] - 2026-10-08

## [0.10.0] - 2026-10-08

## [0.9.0] - 2026-10-07

- Add Clerk and WorkOS user deletion adapters with typed failures and durable worker retries.

## [0.8.0] - 2026-10-07

## [0.7.4] - 2026-10-06

## [0.7.3] - 2026-10-05

- Test generated backend client recreation and reconciliation against Keycloak before account deletion.

- Use aws-lc-rs for cryptographic operations instead of a second ring dependency. Keep the supported algorithms and wire formats.

- Clarify that wire receipts always have an operation ID. Test missing and null IDs against the shared receipt vectors.

## [0.7.2] - 2026-10-04

## [0.7.1] - 2026-10-04

- Return failed erasure replays as terminal 200 receipts. Keep the operation ID and failed job for repair. Share wire receipt tests with the TypeScript client.

## [0.7.0] - 2026-10-04

- Use caret requirements for third-party Rust dependencies so products can take compatible
  updates. Keep Baukit crate versions exact.

- Log inline failure classes without subjects and test the token acquisition timeout.

- Add transactional product erasure, keyed subject fences, durable identity deletion, and a Keycloak admin adapter.
