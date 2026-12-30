# baukit-suite

`baukit-suite` links two apps for one user, signs events with a per-link HMAC secret,
and delivers them through `baukit-jobs`. Receivers authenticate, validate, deduplicate
and apply an event in one PostgreSQL transaction.

Products embed their own `peers.json` and `catalog.json`. App ids are strings.
The crate has no event builders, reward rules, account tables or UI.
`PeerRegistry::peer_metadata(&self, id: &str) -> Option<&PeerMetadata>` returns
metadata for the own app or any peer, including inactive peers. Use `scheme`
when building product action links. `metadata()` keeps the full embedded list.

## Platform receiver and entitlements

Enable `platform` for `platform::router(PlatformReceiver)`, the v1 hub event types,
`TicketVerifier`, `EntitlementCache` and `Entitlements`. Add `postgres` for
`PostgresPlatformInbox`, `PostgresEntitlementCache` and `PLATFORM_MIGRATION_SQL`.
The platform receiver operates independently of peer links.

The inbox passes `EventContext` to the product's `PlatformEventHandler`. With the
PostgreSQL inbox, use `context.postgres()` for writes that must commit with the
receipt. `EntitlementEventHandler` pulls snapshots through `EntitlementSource`
before opening that transaction, then stores them within it. Other events go to
the product handler. Hub reads pull on a cache miss or expiry, share in-flight
requests per subject and cache the contract's free fallback. Source failures
return errors. Configure the hub source and optional distinct event prefix in
`PlatformConfig`; neither has a product-specific default.

Use `EntitlementCache::forget(subject)` for erasure, or
`PostgresEntitlementCache::forget_in_transaction(subject, connection)` within the
product's erasure transaction. These calls also delete revision cursors. Build the
cache with `PostgresEntitlementCache::new(pool, erasures)`: an event for a subject that was ever
erased then creates no row and counts as handled, and a read that ends after the
erasure stores nothing. The suite subject has to be the
erased subject or one that `ProductErasure::further_subjects` returns. A product
without sign-in calls `PostgresEntitlementCache::without_accounts(pool)`.

The middleware that inserts `SuiteUser` has to open `baukit_erasure::with_write_fence`
around the request. The link services write through that fence, and outside it a user
route of `PostgresSuite::router` answers 500. Calls of a peer server and the delivery
worker need no scope. Do not call a link service while the request has a fenced write of
its own open.

A product handler that stores rows about people writes them through
`EventWriteGuard::new(erasures, accounts)`. `lock(context, known_at, subjects)` locks all
people of the event, and `connection_for(subject)` returns `None` for one who was erased
and has not come back. The [receiver guide](../../../docs/platform/platform-receiver.md)
has an example.
`KnownSubjects` around the entitlement handler drops `entitlements.changed` for people the
product does not know. `deliver_erasure_receipt` reports an erasure to the hub,
`HubPreferences` reads the notification settings of an account, and `Acknowledge` handles
events that need no further work. The same guide describes them. Hub events, peer events, and
peer revokes count in `webhook_requests_total`.

After a change that is not an erasure, use
`EntitlementCache::require_revision(subject, product_id, revision)`. It keeps an
expired row at that revision, so an older answer that arrives late is not stored.
Keep receipts for at least 30 days, then prune with
`PostgresPlatformInbox::purge_received_before(cutoff, batch)`. A call ends after 5 minutes, also when
the database never answers, and the next call deletes what is left. The purge locks the rows it
deletes, and PostgreSQL asks for the UPDATE right for that. A runtime role without it needs
`GRANT UPDATE (received_at) ON platform_inbound_receipts`. The cache reads the system column `xmin`
of `platform_entitlement_cache`, which needs `SELECT` on the whole table, so do not grant that
table by column. Custom inboxes can
construct `EventContext::detached()` or `EventContext::with_postgres(connection)`
and must call `PlatformEventHandler::prepare` before claiming a receipt. The
receiver passes its clock through the additive `prepare_at(event, now)` hook;
its default calls existing `prepare` implementations.

`platform::member_copy` (feature `member-copy`) keeps a copy of who may use the product in which
organization. `MemberCopyHandler` stores a request per event, and `MemberJobs` reads the hub in the worker.
See [member copy](../../../docs/platform/member-copy.md).

See [platform adoption](../../../docs/platform/platform-receiver.md) for migration,
configuration, secret rotation and offline ticket verification.

## Runtime assertions

`PostgresPlatformInbox` checks the `ExactlyOneEffect` property of `models/SuiteInbox` before it runs the handler: the receipt insert added exactly one row (`suite.inbox.exactly_one_effect`). A failed `always!` increments `baukit_assertion_failures_total` and logs an error, and the call goes on as before. Tests call `baukit_test::assertions::check()` to fail on it.

## Features

The default build contains the domain, payload catalog and validation, link protocol,
serde contracts and configuration. It has no PostgreSQL, Tokio or HTTP dependencies.
Use `default-features = false` in domain and ports crates.

| Feature | Adds | Enables |
| --- | --- | --- |
| `postgres` | SQLx connection ports, link/inbox/outbox stores, migration constants and erasure adapter. The stores use the `baukit-jobs` outbox and `baukit-erasure` transaction contract. | None |
| `runtime` | Link, ingest, delivery and erasure services, credential validation, rate limits and Tokio timeouts | `postgres` |
| `delivery` | `ReqwestSuitePeerClient` with guarded HTTP egress | `runtime` |
| `http` | Axum router and `SuiteOpenApi` with the suite routes | `runtime` |
| `platform` | Hub receiver, typed events, ticket verification, memory adapters and entitlement reads. PostgreSQL adapters also require `postgres`. | None |
| `member-copy` | `platform::member_copy`, the copy of the members of an organization | `platform`, `postgres` |
| `test-support` | `platform::member_copy::FakeDirectory` for tests | `member-copy` |
| `jobs` | `SuiteJobHandler` and `run_hourly_cleanup` | `runtime` |

Ports that name `PgConnection` require `postgres`. Other ports and serde types
keep their existing paths without features. `SuiteConfig::validate_for` requires
`runtime` because it accepts managed data keys. `SuiteConfig::registry` and
ordinary configuration validation work without features.

Enable `http`, `jobs` and `delivery` for the supplied production adapters.
Use `runtime` with a product-owned `SuitePeerClient` to omit the supplied delivery client.

```toml
# Domain and ports crates:
baukit-suite = { version = "0.54", default-features = false }
# Product adapter crate:
baukit-suite = { version = "0.54", features = ["http", "jobs", "delivery"] }
```

## Product composition

`compose::PostgresSuite` (feature `delivery`) wires the registry, outbox, link store,
peer client, delivery service and erasure adapter. A product supplies its four
port implementations and catalog constants:

```rust
# use std::sync::Arc;
# use axum::Router;
# use baukit_config::LiveSecret;
# use baukit_credential_vault::managed::{ManagedKeys, PostgresKeyRingStore, RingName, RootKey};
# use baukit_erasure::ProductErasure;
# use baukit_jobs::PostgresJobStore;
# use baukit_ratelimit::SharedRateLimitStore;
# use baukit_suite::{
#     adapters::postgres::{SUITE_SECRET_RING, SuiteErasureOwnerLookup},
#     compose::{PostgresSuite, SuiteSettings},
#     config::SuiteConfig,
#     domain::SuiteEvent,
#     ports::{
#         AppliedOutcome, SuiteApplyEvent, SuiteEventApplier, SuiteIdentity, SuiteIdentitySource,
#         SuiteReplaySource, SuiteStoreError,
#     },
# };
# use sqlx::{PgConnection, PgPool};
# use uuid::Uuid;
# const APP_ID: &str = "alpha";
# const PEERS_JSON: &str = include_str!("../../../fixtures/suite-events/v1/peers.json");
# const CATALOG_JSON: &str = include_str!("../../../fixtures/suite-events/v1/catalog.json");
# struct Config { root_key: LiveSecret, previous_root_key: LiveSecret, suite: SuiteConfig }
# struct ProductSuiteIdentitySource;
# impl ProductSuiteIdentitySource { fn new(_pool: PgPool) -> Self { Self } }
# impl SuiteIdentitySource for ProductSuiteIdentitySource {
#     async fn identity(&self, _owner: Uuid) -> Result<SuiteIdentity, SuiteStoreError> {
#         Err(SuiteStoreError::NotFound)
#     }
#     async fn identity_in_transaction(
#         &self,
#         _connection: &mut PgConnection,
#         _owner: Uuid,
#     ) -> Result<SuiteIdentity, SuiteStoreError> {
#         Err(SuiteStoreError::NotFound)
#     }
# }
# struct ProductSuiteReplaySource;
# impl SuiteReplaySource for ProductSuiteReplaySource {
#     async fn replay_since(
#         &self,
#         _connection: &mut PgConnection,
#         _owner: Uuid,
#         _since: jiff::civil::Date,
#     ) -> Result<Vec<SuiteEvent>, SuiteStoreError> {
#         Ok(Vec::new())
#     }
# }
# struct ProductSuiteEventApplier;
# impl SuiteEventApplier for ProductSuiteEventApplier {
#     async fn apply(
#         &self,
#         _tx: &mut PgConnection,
#         _event: SuiteApplyEvent<'_>,
#     ) -> Result<AppliedOutcome, SuiteStoreError> {
#         Err(SuiteStoreError::NotFound)
#     }
# }
# struct ProductSuiteErasureOwnerLookup;
# impl ProductSuiteErasureOwnerLookup { fn new(_pool: PgPool) -> Self { Self } }
# impl SuiteErasureOwnerLookup for ProductSuiteErasureOwnerLookup {
#     async fn owner(&self, _subject: &str) -> Result<Option<Uuid>, sqlx::Error> {
#         Ok(None)
#     }
#     async fn owner_in_transaction(
#         &self,
#         _connection: &mut PgConnection,
#         _subject: &str,
#     ) -> Result<Option<Uuid>, sqlx::Error> {
#         Ok(None)
#     }
#     async fn lock_owner_in_transaction(
#         &self,
#         _connection: &mut PgConnection,
#         _owner: Uuid,
#     ) -> Result<(), sqlx::Error> {
#         Ok(())
#     }
# }
# struct PostgresProfileErasure;
# impl ProductErasure for PostgresProfileErasure {
#     async fn erase(
#         &self,
#         _work: &mut baukit_erasure::PgUnitOfWork,
#         _subject: &str,
#     ) -> Result<(), sqlx::Error> {
#         Ok(())
#     }
# }
# fn example(
#     config: Config,
#     pool: PgPool,
#     limiter: SharedRateLimitStore,
#     job_store: PostgresJobStore,
# ) -> Result<(), Box<dyn std::error::Error>> {
let root = RootKey::with_previous(config.root_key, config.previous_root_key)?;
let keys = ManagedKeys::new(PostgresKeyRingStore::new(pool.clone()), RingName::new(SUITE_SECRET_RING)?, root);
let settings = SuiteSettings::new(APP_ID, PEERS_JSON, CATALOG_JSON, &config.suite, Some(keys))?;
let suite = PostgresSuite::builder(pool.clone(), settings, limiter)
    .identity(Arc::new(ProductSuiteIdentitySource::new(pool.clone())))
    .replay(Arc::new(ProductSuiteReplaySource))
    .applier(Arc::new(ProductSuiteEventApplier))
    .erasure_lookup(
        Arc::new(ProductSuiteErasureOwnerLookup::new(pool.clone())),
        Arc::new(PostgresProfileErasure),
    )
    .build()?;
let routes = Router::new().nest("/api/v1", suite.router(suite.api()));
let worker = suite.worker(Arc::new(job_store))?; // feature `jobs`
let notifier = suite.notifier(); // Some when erasure_lookup was set
# let _ = (routes, worker, notifier);
# Ok(())
# }
```

Delivery jobs carry `suite_delivery_concurrency_key(peer_app)` as their
`concurrency_key`. `suite.worker(store)` and `compose::default_worker_config()`
set `WorkerConfig::max_per_key` to `SUITE_DELIVERY_MAX_PER_KEY` (1), so a
hanging peer holds one worker slot while deliveries to other peers keep
running. A product that builds its own config for `suite.worker_with` should
start from `default_worker_config()` or set `max_per_key` the same way. The key
needs `baukit-jobs` migration 0006.

`build` validates `SuiteConfig` and fails without data keys when peers are configured.
`share_xp(false)` overrides the configuration for
products that never emit XP. An applier that needs the outbox goes to
`suite.module_with(applier)` after the repository exists. Wrap `suite.module()` or
`suite.delivery` for product decorators.

`suite.router(api)` (feature `http`) applies a per-client-IP limit to the
unauthenticated callback, exchange and peer revoke routes through the builder's
`RateLimitStore`, even when the product mounts it outside `baukit_ratelimit::layers`.
The default is 60 requests per minute with a burst of 10, one trusted proxy hop,
and fail closed. Set `.public_rate_limit(SuitePublicRateLimit::from_options(&rate_limit)?)`
to take proxy trust, fail mode and key prefix from the product. Signed inbound events
keep their per-link and per-source buckets, which the service charges after it has read the link and
checked the signature. Mount the suite router inside the product's rate limiter, so that a flood of
unsigned events stops before that work. There is no unlimited router: `adapters::public_limit::limited_router(state, store,
limit)` is the only other way to mount the suite routes.

## Hosted authorize pages

See [hosted authorize pages](../../../docs/platform/suite-events.md#hosted-authorize-pages)
for per-peer URL settings, validation, builders and deployment requirements.

## Data keys

Managed data keys of `baukit-credential-vault` seal the link secrets and the PKCE verifiers. Each
row names the ring and the version of its key, and a foreign key stops PostgreSQL from deleting a
key that a row still uses. Compose a `KeyRotation` with `SuiteSecretRows`, call `start` before the
product serves requests, and supervise `run` and `run_refresh` with clones of the `ManagedKeys` that
the suite gets. The rotation seals every row of an older key again in batches and skips locked rows
until the next pass.

A write whose key is gone seals its secret again with the current key. A read whose key is gone
reads the row again. So an instance with an old cache loses nothing.

## Product contracts

Implement `SuiteEventApplier`, `SuiteReplaySource` and `SuiteIdentitySource`.
The applier receives the validated payload, owner, reward mode and replay flag.
It returns `AppliedOutcome` with `Granted`, `NoRule` or `Capped` and an optional
ledger entry id. Replay must return `NoRule` or `Capped` with no ledger entry.

`ValidatedPayload::deserialize<T>()` reads a product-owned type. Put
`#[serde(deny_unknown_fields)]` on that type. Typed builders stay in the product.
Its `PayloadError` converts to `SuiteStoreError::PayloadInvalid` through `?`.
The inbound HTTP route returns 422 `suite_payload_invalid`; delivery treats
422 as a permanent rejection. Use `domain::validation` field validators to
share bounds with typed parsers. Keep `InvalidData` for corrupt stored data.

Convert the `sqlx::Error` of a product query with `?` or `SuiteStoreError::from`, also in a product
type that wraps `SuiteApi`. The conversion returns `Unavailable` when the database cannot be reached,
`Timeout` for a lock or statement timeout and `InvalidData` or `Storage` for every other error. The
suite routes answer `Unavailable` with 503 `suite_unavailable`, `Retry-After` and
`x-baukit-unavailable-scope: service`. A query mapped to `Storage` by hand turns the same outage into a
500, which a peer or a client does not take as a reason to wait.

Return `Capped` when an owner reached a permanent cap. Ingest records the event
and returns 200, so the sender stops. Return
`SuiteStoreError::QuotaExceeded { retry_after_seconds }` for a quota that
resets. The route returns 429 `suite_quota_exceeded` with `Retry-After` and
rolls back the applier writes. Delivery retries 429 up to ten attempts and
honors `Retry-After` up to 300 seconds. Only a job that exhausts its attempts
counts toward the circuit.

Return `SuiteStoreError::Refused` from any port when the product refuses the call for this account, for
example because a consent is missing. The routes answer 403 `forbidden`, and jobs do not retry. For an
inbound event the peer reads 403 like a lost authorization. It sets its link to `needs_attention` and
sends nothing more until the person enables the link again. Do not use `LinkRevoked` for a refusal,
because the peer then marks its link as revoked for good.

Override `SuiteEventApplier::lock_owner(&mut PgConnection, owner)` when product
writers lock an owner row. Ingest calls this hook after its suite advisory lock
and before locking the link. For example, a product can take `FOR NO KEY UPDATE` on its `users` row.
Lock deleted and deactivated owners too and check that state in `apply`.
A filter in `lock_owner` turns connection tests and duplicate redeliveries
for those owners into a permanent 404 `suite_rejected`.
The default hook does nothing, so existing appliers compile unchanged.
See the [crate lock order](https://docs.rs/baukit-suite/latest/baukit_suite/#postgresql-lock-order)
when implementing transaction ports.

Call `SuiteEventOutbox::lock_owner_in_transaction` before locking or writing
product rows. Emit `SuiteEvent`s through `enqueue_in_transaction` before
committing the domain write. Without that owner lock, enqueue returns
`SuiteStoreError::Timeout` on contention and leaves the transaction usable.
Implement identity lookup and history reads on the
provided connection so neither acquires another connection during that transaction.

Use `SuiteConfig` as the product's `suite` configuration section. Call
`validate_for` with the embedded peers and the managed data keys at startup. Provide
a `baukit_ratelimit::SharedRateLimitStore` or any other `RateLimitStore`; use Redis
for multiple processes.

Copy `SUITE_MIGRATION_SQL`, `SUITE_RUNTIME_MIGRATION_SQL`,
`SUITE_LOCK_ORDER_MIGRATION_SQL`, `SUITE_RECORD_IDS_MIGRATION_SQL`,
`SUITE_DELIVERY_PROBES_MIGRATION_SQL` and `SUITE_VALIDATE_LINK_CHECKS_MIGRATION_SQL`
after the jobs migrations for products adding suite tables. Then copy `DATA_KEYS_MIGRATION_SQL`
of `baukit-credential-vault`, unless the product has it already, `SUITE_DATA_KEYS_MIGRATION_SQL`,
`SUITE_DATA_KEYS_VALIDATE_MIGRATION_SQL`, `SUITE_LINK_DATA_KEY_INDEX_MIGRATION_SQL`,
`SUITE_REQUEST_VERIFIER_DATA_KEY_INDEX_MIGRATION_SQL`,
`SUITE_REQUEST_SECRET_DATA_KEY_INDEX_MIGRATION_SQL` and `SUITE_LINK_WITHHELD_MIGRATION_SQL`. Products that already
applied `003` add `006_suite_delivery_probes.sql` and `007_suite_validate_link_checks.sql`
as new migrations. It drops the failed-job trigger and `suite_failed_delivery_jobs`,
and schedules a probe one hour out for links that are already disabled. Keep applied
suite migrations when
their schema matches the shipped SQL, apart from product owner foreign keys.
Keep the original filenames and SQLx migration history. Do not copy or run the
crate's `001` and `002` again when their schema is already applied.
Migrations do not run on startup. Add any missing owner foreign keys in the product.
Products upgrading from 0.10.2 add `003_suite_lock_order.sql` as a new product
migration after their applied runtime migration. It removes the link foreign key
from failed-job accounting records and replaces the job failure trigger. Existing
failure records stay accounted; the new store accounts later records before it
reads health or queues work. Deploy this migration before the new store code.
Products upgrading past 0.30.6 add `005_suite_record_ids.sql` the same way, before
the store code that seals secrets as vault v2 records.

Use `PostgresSuiteErasure` and `erase_with_suite` to check erasure admission before
notifying peers, then delete suite rows in the erasure transaction. Replays and
rejected requests return without revoking the current profile's links.
Preflight makes no writes and takes no locks. The erasure transaction repeats
every check after notification. Two concurrent first requests with the same key
may both notify for the current profile being erased. Implement
`SuiteErasureOwnerLookup::lock_owner_in_transaction` with a product owner row
lock. The adapter takes the suite advisory lock first, so domain writes that
use the outbox owner lock finish before cleanup.

An erasure does not wait for a peer. When a peer misses the revoke, its user still sees the link as active. The
next event the peer sends gets a 401 and sets its link to `needs_attention`. A peer that only receives shows
the link until its user disconnects it. A retry after the erasure would need the link secret, which the
erasure deletes.

The cleanup revokes links older than 7 days that never delivered or received an event, and tells the peer
with the same `suite.links.revoke` job as a disconnect. It deletes a link 30 days after it was revoked. A link
whose events the product withheld stays until 365 days after the last one, as far back as `replay` goes.

Hourly cleanup outlives storage errors and panics. It logs them and increments `suite_cleanup_failures_total`.
It waits for the next UTC hour boundary after a failure. A database advisory
lock lets one replica run cleanup while the others skip the concurrent run.

## Packaging

The crate archive includes every file in `migrations/`, from `001_suite.sql` to
`014_platform_member_copy.sql`.
These are the only embedded runtime files.
Protocol fixtures ship with `baukit-test` under its `suite` feature; products
provide their own peers and catalog at runtime.

Before the release train publishes the connection-based `baukit-jobs` API,
verify both pending packages together:

```sh
cargo package --manifest-path rust/Cargo.toml -p baukit-jobs -p baukit-suite --all-features
```

Cargo builds the extracted archives against the pending jobs archive. A suite-only
package check against published `baukit-jobs` 0.9.0 uses its older transaction API.

See [suite adoption and protocol](../../../docs/platform/suite-events.md) for
configuration keys, public signatures, route mounting, worker wiring, client
integration and the adoption checklist.
