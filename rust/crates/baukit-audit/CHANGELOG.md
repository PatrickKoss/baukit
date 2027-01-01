# Changelog

All notable changes to `baukit-audit` are documented here.

## [Unreleased]

### Fixed

- `0004_baukit_audit_archive.sql` applies without the activity feed. It failed in a product that has no table `baukit_activity_entries`. A copy that already ran stays as it is.

## [0.55.0] - 2026-12-31

### Added

- `MAX_CODE_LEN` is public. It is the longest `Code` in bytes, for the schema of an API that takes action codes.

## [0.54.0] - 2026-12-31

### Breaking

- `ActivityEntry` and `NewActivity` have the field `decision: Option<ActivityDecision>`, recording the owner's answer to an agent that had to ask first. `0003_baukit_activity_decisions.sql` adds the column.
- `AuditAction::ApiTokenCreated` and `ChangedClientGrant` have the field `ask_first`.
- Breaking: the audit event format is version 3 (`EVENT_VERSION`), because created tokens and changed client grants record `ask_first`. Entries of versions 1 and 2 still verify. A reader of 0.53.0 does not know the field.

### Added

- Feature `archive`: `ArchiveStore` stores archived entries as objects that are never overwritten, `ArchiveError` separates an absent object from an unreachable store, and `test-support` adds `MemoryArchiveStore` and `check_archive_store_conformance`.
- Feature `archive-job`: `AuditArchive`, `AuditArchiveJob` and `ActivityArchive` move old audit chains and activity feeds into an object store, verify archived chains and delete expired segments. Each store carries a `StoreId` in `ArchiveStores` and belongs to one database. Migrations `0004_baukit_audit_archive.sql` and `0005_baukit_activity_archive.sql` add the archive tables.
- Feature `archive-job`: `ActivityRequests`, `PostgresActivityRequests`, `ActivityRequestJob` and `activity_request_purges` let an account ask for its archived activity. Migration `0006_baukit_activity_requests.sql` adds the request tables.
- Gauge `audit_chain_last_verified_timestamp_seconds` (`LAST_VERIFIED_METRIC`) records when a worker last set `audit_chain_broken_tenants`. The archive job exports `audit_archive_last_verified_timestamp_seconds` and `audit_archive_oldest_due_updated_timestamp_seconds` alongside its run and chain metrics.

## [0.53.0] - 2026-12-29

### Added

- `Via` names the credential behind a change: a session, an API token, an OAuth client or the system.
- The feature `activity` adds a feed that the owner of an account reads: `ActivityLog`, `PostgresActivityLog`, `MemoryActivityLog`, migration `0002_baukit_activity.sql` and `activity_purges`. Repeats of one edit within 10 minutes count in one entry. Entries go after 400 days.
- `ActivityFilter::with_via` filters the feed by one credential or, with `ViaFilter::OwnSession`, by what the owner did in the own session.
- `SecurityActivity` and `AffectedAccount::entry_for` say which audit events a user sees in the feed. `FeedAuditEvents` of `baukit-erasure` writes these copies.
- `client_grant_changed` records a created, changed, revoked or reconnected client grant with the permissions after the change.
- `billing_changed` records a sale with the number of the invoice or purchase. The entry stays 10 years after the end of its calendar year.
- `AuditAction::ConsentChanged` has `given_at`, the time a withdrawn consent was given.
- `TransactionalAuditEvents::begin` begins the transaction of a change that `record_in` records. It has a default.

### Changed

- **Breaking:** `EVENT_VERSION` is 2. `ApiTokenCreated` has `permissions`. Entries of version 1 still verify.
- **Breaking:** each tenant has three chains, `AuditChain::Main`, `Consent` and `Billing`, so a consent or a sale that stays for years holds no sign-in back. `AuditLog::entries` and `head` take the chain. `StoredEntry` and `EntryHeader` have a `chain`, `ChainVerifier::new` takes it, `ChainBreak::Chain` replaces `ChainBreak::Tenant` and `TenantVerification::Broken` names the chain. No migration is needed: the column `tenant_id` holds the tenant followed by `#consent` or `#billing` for the two new chains. An SQL query of your own that compares `tenant_id` reads only the main chain.
- **Breaking:** a `TenantId` has at most 120 bytes and does not end with `#consent` or `#billing`.
- **Breaking:** `AuditLog::retain_batch` takes a `RetentionCursor` and returns a `RetentionBatch` with the next one. `RetentionOutcome` has only `redacted` and `deleted`.
- **Breaking:** `DataClass` has `Consent` and `Billing`, and `RetentionPolicy::cutoff` replaces `RetentionPolicy::period`. Privacy entries stay 400 days instead of 3 years. Consent entries stay while the consent is active and 3 years after it ends.

### Fixed

- The crate builds without the features `maintenance` and `test-support` without a warning about an unused import.
- The log line `audit chain verification failed` names the cause, without a value of a row. Before, it said only that the audit store failed.
- A failed maintenance job logs its cause once, without a value of a row, in the line `cause of a job error` with its `error_code`, for example `audit_chains_unavailable` or `next_slot_not_enqueued`. Before, only the code was left. A failed retention is logged also when a chain could not be read.

## [0.52.0] - 2026-12-25

### Changed

- `last_error` of the maintenance job is a code, such as `audit_chains_unavailable` or `next_slot_not_enqueued`, and the job runner logs it.
- The README shows how the audit purge gets a database login of its own, so that the login of the API cannot delete entries.

## [0.51.4] - 2026-12-23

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

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

- Fix: an entry appended while `ChainVerification` walks its tenant is no longer reported as a broken chain, and neither is a chain whose expired start another run deletes during the walk. `BaukitAuditChainBroken` paged for both. Up to 500 entries appended during the walk are checked too, the rest in the next run.
- Fix: `ChainVerification::verify_all` returns an error when it could not read a chain, after it verified the others, so the maintenance run fails and tries again. Before, it reported success and could set `audit_chain_broken_tenants` to 0 while a broken chain was unreadable. The gauge now keeps its value in that case.
- Fix: retention works in batches of 1000 rows, each in short transactions, and the chain verifies after every batch. Before, one transaction redacted and deleted every expired row of a tenant while each audited action of that tenant waited, and a backlog that ran into `statement_timeout` failed every day. `purges` and `AuditMaintenanceJob` stop between tenants and batches when the run is cancelled. A tenant whose chain could not be read keeps its rows until a run reads it.
- Breaking for an `AuditLog` of your own: implement `retain_batch` instead of `apply_retention`, which now calls it until nothing expired is left. `RetentionOutcome` has the new field `more`.
- `purges` returns the number of broken chains as `PurgeBatch::findings`, so a product without a worker can fail its maintenance CronJob for one.
- Fix: a retention batch redacts at most 1000 payloads. PostgreSQL could run the limited `SELECT` inside `IN (...)` once per row, and one batch then redacted every expired payload of the tenant.

## [0.46.0] - 2026-12-14

- `purges` verifies every chain and applies retention as part of the maintenance run. Use it instead of `AuditMaintenanceJob`.

## [0.45.0] - 2026-12-13

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

- Breaking: `AuditMaintenanceJob` gains a clock type parameter and `with_clock`; retention and purge cutoffs come from the clock. See `docs/migrations/clock-and-rng-ports.md`.
- `MemoryAuditLog` (feature `test-support`) is an in-memory `AuditLog` with the chain, pseudonym and retention rules of `PostgresAuditLog`. `tests/adapter_vs_fake.rs` holds the two equal on generated command streams.

## [0.42.0] - 2026-12-11

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

- Add `Confidential<T>` for columns classed `confidential-prototype`. `reveal` writes the new `confidential_read` event (security class) before it returns the value, and returns an error instead of the value when the write fails.
- Add `AuditAction::OwnDataExported`, a `data_exported` entry whose actor is the account itself. `DataExported` still records the system as actor. An exhaustive `match` on `AuditAction` needs arms for `OwnDataExported` and `ConfidentialRead`, and one on `AuditEvent` needs `ConfidentialRead`.

## [0.37.0] - 2026-12-03

- Add the `consent_changed` event (privacy class) and `AuditAction::ConsentChanged`, with the purpose, the policy version and `ConsentChange::{Granted, Withdrawn}`. `PostgresConsentStore` in baukit-data-subject emits it.
- New crate: typed audit events (schema v1), a per-tenant SHA-256 hash chain with a documented
  canonical encoding, the `AuditLog` port with a PostgreSQL adapter, database triggers that deny
  `UPDATE`, `DELETE` and `TRUNCATE`, retention per data class behind an anchor, pseudonymous subjects
  for erasure, chain verification with `audit_chain_verifications_total` and
  `audit_chain_broken_tenants`, and the recurring `audit.maintenance` job.
- The `AuditEvents` port records an `AuditAction` (login, role change, API token create and revoke,
  export, erasure, config change) with `NoAuditEvents` as the no-op. `TransactionalAuditEvents`
  adds `record_in`, which appends inside the caller's PostgreSQL transaction.
  `PostgresAuditEvents` implements both: it turns account ids into pseudonyms, and an erasure entry
  forgets the pseudonym in the same transaction. Features: `postgres` (store and adapter),
  `maintenance` (verification and the job), `test-support` (`RecordingAuditEvents`). Default is
  `postgres` and `maintenance`.
