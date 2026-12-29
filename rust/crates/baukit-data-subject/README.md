# baukit-data-subject

Data subject v1 wire types, identifier normalization and Ed25519 DSSE receipts.
The core has no HTTP or database dependencies. The default `server` feature adds
public discovery, authenticated erasure and opt-in export routes, a PostgreSQL
operation store and a durable worker. The default features `consent` and `activity`
add [consent records](#consent-records) and the [activity feed](#activity) of a user.

```toml
[dependencies]
baukit-data-subject = { version = "0.53", default-features = false }
serde_json = "1"
```

Verify a receipt using discovery obtained from the trusted service:

```rust
use baukit_data_subject::{DiscoveryDocument, DsseEnvelope, ReceiptPayload, ReceiptVerifier};

fn verify(discovery_json: &[u8], envelope_json: &[u8])
    -> Result<ReceiptPayload, Box<dyn std::error::Error>>
{
    let discovery: DiscoveryDocument = serde_json::from_slice(discovery_json)?;
    let envelope: DsseEnvelope = serde_json::from_slice(envelope_json)?;
    let verifier = ReceiptVerifier::from_discovery(&discovery)?;
    Ok(verifier.verify(&envelope)?)
}
```

Match the returned service, operation ID, kind and subject reference against the
operation you requested. `ReceiptSigner::from_pkcs8_pem` and `from_pkcs8_der`
load a product's Ed25519 private key. `receipt_key()` returns its current public
discovery entry; `sign()` signs a validated `ReceiptPayload`.

`normalize_request` checks discovery limits and accepted types. Keep its result
transient and store only an HMAC of its serialized normalized body. Raw and
normalized identifier debug output is redacted. Validation errors expose safe
codes without retaining rejected input.

See the [HTTP contract](../../../docs/platform/data-subject-contract.md)
for paths, authentication, status semantics, export parts and exact receipt
encoding. The [public test fixtures](../../../fixtures/data-subject/v1/README.md)
include independent OpenSSL signatures. Never deploy their test private key.

## Portable export format

`PortableExport` is format version 1 of the account export for data
portability. Its JSON Schema is `schema/export-v1.schema.json`, also available
as `EXPORT_SCHEMA`. The constructors refuse anything the schema refuses:

```rust
use baukit_data_subject::{PortableCategory, PortableExport, PortableExportError};
use serde_json::json;

fn export(now: jiff::Timestamp) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let items = PortableCategory::new("items", vec![json!({"name": "first"})])?;
    let document = PortableExport::new(now, vec![items])?;
    Ok(serde_json::to_vec(&document)?)
}

fn import(bytes: &[u8]) -> Result<usize, PortableExportError> {
    Ok(PortableExport::parse(bytes)?.categories().len())
}
```

See the [data portability guide](../../../docs/guide/data-portability.md) for
the format rules and the switching process.

## Mounting the erasure server

Copy the jobs migrations, `baukit-credential-vault`'s `migrations/0001_baukit_data_keys.sql`, the
erasure migrations and this crate's
`migrations/0001_data_subject.sql`, `migrations/0002_data_subject_exports.sql`,
`migrations/0004_data_subject_expired_attempt.sql` and
`migrations/0005_data_subject_cancelled_job.sql`
into the product's migration sequence, in that order. `0001_data_subject.sql`
adds a trigger to `job_outbox` and references
`erasure_operations`, so it must run after the `baukit-jobs` and `baukit-erasure`
migrations. `POSTGRES_MIGRATION_SQL`, `POSTGRES_EXPORTS_MIGRATION_SQL`,
`POSTGRES_EXPIRED_ATTEMPT_MIGRATION_SQL` and `POSTGRES_CANCELLED_JOB_MIGRATION_SQL` expose
these migrations. Apply all four even for erasure-only products. Apply
migrations at deploy time. All stores below must point to the same database.
Products grant their application role access to `data_subject_operations` and
`data_subject_export_parts` like any other table.

Implement `DataSubjectProduct` against the product's tables. `resolve` receives
transient normalized identifiers and returns opaque internal subject IDs.
`erase` deletes owned database records and returns safe category counts and
legal restrictions. Both methods use the supplied connection, do not commit and
do not contact external systems. `erase` must tolerate an already absent record.

The example takes a real product adapter and a configured `baukit-auth` verifier.
It uses retain mode for a shared identity account:

```rust,no_run
use std::sync::Arc;
use axum::{Router, middleware};
use baukit_auth::{AuthState, establish_principal};
use baukit_config::Secret;
use baukit_data_subject::{
    DataSubjectConfig, DataSubjectHandler, DataSubjectProduct, IdentifierType,
    PostgresDataSubjectStore, ReceiptSigner, Service,
    authenticated_routes, discovery_routes,
};
use baukit_erasure::{
    ErasureHashKeys, ErasureService, IdentityRetention, NoAccountDeleter, PostgresErasureStore,
};
use baukit_jobs::{PostgresJobStore, WorkerConfig, WorkerRunner};
use sqlx::PgPool;

type Store = PostgresDataSubjectStore<NoAccountDeleter>;
type Handler<P> = DataSubjectHandler<P, NoAccountDeleter>;

fn mount<P: DataSubjectProduct>(
    pool: PgPool,
    auth: AuthState<baukit_auth::OidcVerifier>,
    product: Arc<P>,
    signer: ReceiptSigner,
    hash_key: Secret<String>,
    erasure_keys: ErasureHashKeys,
) -> Result<(Router, WorkerRunner<Handler<P>>, Store), Box<dyn std::error::Error>> {
    let erasure = ErasureService::new(
        PostgresErasureStore::new(pool.clone(), erasure_keys),
        IdentityRetention::<NoAccountDeleter>::Retain,
    )?;
    let config = DataSubjectConfig::new(
        Service { name: "billing".into(), version: "4.2.0".into() },
        ["privacy-officer".into()].into_iter().collect(),
        vec![IdentifierType::Email, IdentifierType::AccountId],
        signer,
        hash_key,
        erasure,
    );
    let store = PostgresDataSubjectStore::new(pool.clone(), config)?;
    let protected = authenticated_routes(store.clone(), product.clone())
        .layer(middleware::from_fn_with_state(auth, establish_principal));
    let app = baukit_http::layers(
        protected.merge(discovery_routes(store.clone())),
        baukit_http::HttpOptions::default(),
    );
    let worker = WorkerRunner::new(
        Arc::new(PostgresJobStore::new(pool)),
        Arc::new(DataSubjectHandler::new(store.clone(), product)),
        WorkerConfig::default(),
    )?;
    Ok((app, worker, store))
}
```

Configure `PrincipalClaimMapping::client_id_claim` for the provider's machine
client claim. Tokens need `data-subject.erase` and an allowed client ID. API
tokens cannot call these routes. Discovery stays outside authentication and
advertises erasure and any configured export support. Serve `app` through the
product's HTTP runtime and run
`worker.run(shutdown)` through its worker supervision.

Keep both hash keys stable with at least 32 bytes of secret material each.
Load the signer from the product's secret configuration. Before constructing
the store, set `previous_receipt_keys`, `limits`, `operation_retention` or
`max_attempts` on the config when the product needs different defaults. Set
`identity_deletion_timeout` to change the wait for identity deletion after local
erasure. It defaults to 24 hours and must be positive and no longer than 30 days.
Previous keys must have `ReceiptKeyStatus::Previous` and distinct valid key IDs.
Default operation retention is 400 days and the default maximum is five attempts.

POST resolves identifiers and commits a pending operation and job together.
The job stores only internal subject IDs, erases all matched subjects in one
transaction, applies their authentication fences and removes its execution
payload. Retain mode signs the result in that transaction. Delete mode waits
for provider completion before signing. No match still produces a signed
`notFound` result.
Legal obligations produce `restricted`. A failed attempt rolls back all subjects;
exhaustion yields `failed` with `data_subject_operation_failed` and no receipt.
Resolver failures happen before acceptance and return a safe `internal` error.

Authentication fences work only when product requests call
`baukit_erasure::reject_fenced_subject` and profile creation calls
`PostgresErasureStore::guard_subject`. Use the same `ErasureHashKeys` as the
product's self-service profile erasure, and start its rotation before the first request. Retain mode permits a new empty profile
only after a fresh login strictly after the fence and no unfinished erasure.

For delete mode, pass `IdentityRetention::Delete` with the product's provider
adapter, provider ID, timeout and maximum attempts. Also register the existing
`baukit_erasure::IdentityDeletionHandler` in a worker. The data subject transaction
queues that handler without calling the provider inline. The data subject
operation stays pending without a receipt until every linked identity deletion
completes. The handler's `data-subject.finalize` job checks after one second,
then doubles the delay up to 60 seconds. Its payload holds only the operation ID
and check count. No check is scheduled beyond the deadline set by
`identity_deletion_timeout`, measured from the end of local erasure and recorded
in that transaction. Finalization signs the result in a separate transaction.
Provider failure or an expired
deadline yields a failed data subject operation without a receipt; product
records stay erased and sessions stay fenced. Identity deletion jobs remain
queued after a timeout. Later provider success cannot change the failed data
subject operation. Retain and monitor failed identity jobs for operator repair.

Call `store.purge_expired(jiff::Timestamp::now(), 1_000).await?` in a product recurring
job. Use `baukit_jobs::FixedUtcInterval` for daily slots, include the slot
identifier in that job's idempotency key, and enqueue its next slot through
`PostgresJobStore::enqueue_in_transaction`. Each purge call deletes at most the
specified number of expired operations and their execution and finalization
jobs. It also deletes at most that many expired export parts independently of
operation retention. Its return value counts operations. It keeps unexpired
operations and receipts, identity fences and identity deletion jobs.

## Enabling exports

Erasure-only products still implement `DataSubjectProduct` without an export
method. Add the separate `DataSubjectExportProduct` implementation to the
product's existing adapter, here named `BillingProduct`, and enable it before
constructing the store:

```rust
use std::sync::Arc;
use baukit_data_subject::{
    DataSubjectConfig, DataSubjectExportProduct, ExportCategory, LocalSubject,
};
use baukit_erasure::NoAccountDeleter;
use sqlx::PgConnection;
# use baukit_data_subject::{DataSubjectProduct, ErasureReport, NormalizedIdentifier};
# struct BillingProduct;
# impl DataSubjectProduct for BillingProduct {
#     async fn resolve(
#         &self,
#         _connection: &mut PgConnection,
#         _identifiers: &[NormalizedIdentifier],
#     ) -> Result<Vec<LocalSubject>, sqlx::Error> {
#         Ok(Vec::new())
#     }
#     async fn erase(
#         &self,
#         _connection: &mut PgConnection,
#         _subject: &LocalSubject,
#     ) -> Result<ErasureReport, sqlx::Error> {
#         Ok(ErasureReport::default())
#     }
# }

impl DataSubjectExportProduct for BillingProduct {
    async fn export(
        &self,
        connection: &mut PgConnection,
        subject: &LocalSubject,
    ) -> Result<Vec<ExportCategory>, sqlx::Error> {
        let records = sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT jsonb_build_object('invoiceId', id, 'total', total) \
             FROM invoices WHERE subject_id = $1 ORDER BY id",
        )
        .bind(&subject.subject_id)
        .fetch_all(connection)
        .await?;
        Ok(vec![ExportCategory { name: "invoices".into(), records }])
    }
}

fn enable_exports(
    config: DataSubjectConfig<NoAccountDeleter>,
    product: Arc<BillingProduct>,
) -> DataSubjectConfig<NoAccountDeleter, BillingProduct> {
    let mut config = config.with_export(product);
    config.limits.max_export_part_bytes = 8_388_608;
    config.export_retention = jiff::SignedDuration::from_hours(7 * 24);
    config
}
```

Use the same product instance in `with_export`, `authenticated_routes` and
`DataSubjectHandler`. Export uses the configured export product's resolver.
`with_export` requires the export trait at compile time. Without it, discovery
omits export and all export routes return 404. Clients need the allowed machine
identity and `data-subject.export` scope to start, poll or download an export.
An erasure scope alone grants no export access.

The existing handler exports all resolved subjects in one transaction and signs
the part list with the stored bytes. Each part is compact JSON shaped as
`{"category":"invoices","records":[...]}`. Categories sort by name; records
keep product order. Whole records fill each part greedily within the byte limit,
including JSON wrapper bytes. An empty category emits an empty array part.
A record or wrapper that cannot fit fails with
`data_subject_export_record_too_large`, rolls back product work and stores no
parts or receipt. Export does not apply erasure fences or delete identity accounts.

Download each part at
`GET /api/v1/data-subject/exports/{operationId}/parts/{partNumber}` after completion.
Verify the receipt with `ReceiptVerifier::from_discovery`, then hash each part's
exact response bytes and compare its length and SHA-256 with the signed `parts`
entry. Every part parses independently as JSON. Pending downloads return 409;
known expired parts return 410, including after purge. Unknown numbers return 404.
Receipts remain available until operation retention ends.

## Consent records

The `consent` module keeps the proof of consent that GDPR Art. 7(1) asks for. Every grant and
withdrawal is a row in `consent_records` with the account, the purpose, the policy version the
account saw, the source (`user` or `global_privacy_control`) and the time. Triggers refuse `UPDATE`
and `TRUNCATE`; only erasure deletes rows, by account. Copy `CONSENT_MIGRATION_SQL` into the product's
migrations.

The login of the product needs `SELECT`, `INSERT` and `DELETE` on `consent_records`. It needs no `UPDATE`, which
the trigger refuses anyway.

It lives in this crate because consent is a data subject right next to export and erasure, and the
erasure and export conventions here apply to it. The audit chain in `baukit-audit` keeps a
pseudonymous `consent_changed` entry for each row, so the proof that a decision happened outlives the
erased rows without naming the person.

`ConsentPolicy` comes from configuration:

- the current policy version; a decision under any other version gets `consent_policy_version_stale`,
- the purposes,
- the exempt purposes, which need no consent (strictly necessary storage). This list is configuration
  because the Digital Omnibus may move the cookie rule from TDDDG section 25 into GDPR Art. 88a,
- the purposes a `Sec-GPC: 1` request opts out of, usually `sale` and `share` for the CCPA.

`consent_routes` serves three routes for the authenticated caller. Each one reads or writes only the
principal's own rows (`WHERE account = $1`), so there is no id another caller could guess.

| Route | Result |
|---|---|
| `GET /me/consents` | policy version, purposes, exempt purposes and the latest decision per purpose |
| `GET /me/consents/history` | every decision, oldest first: the export and the proof |
| `PUT /me/consents/{purpose}` | `{"decision": "granted" \| "withdrawn", "policyVersion": "..."}` |

A request with `Sec-GPC: 1` records a withdrawal for each covered purpose that is not withdrawn yet,
and a grant for a covered purpose in the same request gets `409 consent_global_privacy_control_conflict`.
Layer `record_global_privacy_control` on the other authenticated routes so the signal counts wherever
it arrives. When the store cannot record the opt-out, the middleware answers 503 instead of running the
handler. Mount the routes inside the authentication and rate-limit layers and merge `ConsentOpenApi`
into the product's OpenAPI document.

Call `withdraw_and_erase_consents` in the product's erasure transaction, before the erasure itself is recorded.
It writes a withdrawal with the date of the consent to the audit log for each active consent, and then deletes
the records. The log can so prove the consent after the account is gone. `erase_consents` only deletes, for a
product without an audit log.

Code that processes personal data checks the consent in its own transaction. `consent_permits` takes the
connection, the policy, the purpose and every account name of one person, and the latest decision among
them counts. `consent_permitted_subjects` does the same for many people in one query. A withdrawal that
commits after the check does not stop the transaction that already passed it.

To keep the decisions of an account still until your transaction ends, call `lock_consents` before you read
them. `PostgresConsentStore::record` and `withdraw_and_erase_consents` take the same lock, so they wait.
`try_lock_consents` returns `false` instead of waiting. Use it when your transaction already holds a row that
a consent write may need.

The routes and the middleware record decisions at the system time. To run them on another clock, such as
`baukit_test::SimClock` in a test, build the service with `ConsentService::with_clock` and mount
`consent_routes_with_clock` and `record_global_privacy_control_with_clock`.

## Activity

`GET /me/activity` shows a signed-in user what happened in the own account: own changes, changes of an API token
or a connected agent, and what support did. It reads the feed that `baukit-audit` writes with its feature
`activity`. The feature `activity` of this crate is on by default.

```rust
use std::sync::Arc;

use axum::{Router, extract::FromRef, http::Method};
use baukit_audit::{ActivityError, PostgresActivityLog};
use baukit_auth::{HasAuthState, access::{Access, Route}, client_grant::GrantOwner};
use baukit_data_subject::activity::{
    ActivityLabels, ActivityService, LabelSet, PostgresCredentialLabels, WantedLabels, activity_routes,
};
use sqlx::PgPool;
use uuid::Uuid;

const ROUTES: &[Route] = &[(Method::GET, "/me/activity", Access::SessionOnly)];

#[derive(Clone)]
struct NoteTitles(PgPool);

impl ActivityLabels for NoteTitles {
    async fn labels(&self, owner: Uuid, wanted: &WantedLabels) -> Result<LabelSet, ActivityError> {
        let ids: Vec<Uuid> = wanted.targets("note").collect();
        let titles: Vec<(Uuid, String)> =
            sqlx::query_as("SELECT id, title FROM notes WHERE owner_id = $1 AND id = ANY($2)")
                .bind(owner)
                .bind(ids)
                .fetch_all(&self.0)
                .await?;
        let mut labels = LabelSet::default();
        for (id, title) in titles {
            labels.name_target("note", id, title);
        }
        Ok(labels)
    }
}

type Labels = (PostgresCredentialLabels, NoteTitles);
type Activity<O> = ActivityService<PostgresActivityLog, Labels, O>;

fn service<O: GrantOwner>(pool: PgPool, accounts: Arc<O>) -> Activity<O> {
    let labels = (PostgresCredentialLabels::new(pool.clone()), NoteTitles(pool.clone()));
    ActivityService::new(PostgresActivityLog::new(pool), labels, accounts)
}

fn routes<St, O>() -> Router<St>
where
    St: HasAuthState + Clone + Send + Sync + 'static,
    O: GrantOwner,
    Activity<O>: FromRef<St>,
{
    activity_routes::<St, PostgresActivityLog, Labels, O>()
}
```

Mount the route inside the authentication and rate-limit layers, add the line of `ROUTES` to the access table and
merge `ActivityOpenApi` into the OpenAPI document. The handler itself answers 403 to an API token and an agent too.
Do not offer the feed as an MCP tool, because it is a profile of behaviour.

`GrantOwner` maps the principal to the account id. Pass the implementation that `GrantCheck` uses. Its id must be the
`owner_id` in `api_tokens` and `client_grants` and the id in `FeedOwner::Account`. The request never names an owner.

| Parameter | Meaning |
|---|---|
| `from`, `to` | required, RFC 3339, `to` is excluded, at most 92 days apart |
| `action` | an action code, repeated for more than one, at most 32 |
| `via` | only `session`: what the user did in the own session, without a token or an agent. Not together with `viaId` |
| `viaId`, `targetId` | the id of a token or client grant, and the id of an object |
| `limit`, `cursor` | 1 to 200 entries, 50 by default, and `nextCursor` of the page before |

A cursor belongs to one user, one period and one set of filters, so a client keeps `from` and `to` while it pages.
A period that begins before the oldest entry returns the entries there are.

```json
{
  "items": [
    {
      "id": "019b3f0e-6a10-7c55-9c5b-0d6b0a3b7c11",
      "occurredAt": "2026-12-20T18:04:11Z",
      "action": "note.deleted",
      "outcome": "succeeded",
      "actor": {"kind": "self"},
      "via": {"kind": "api_token", "id": "0192f0c4-7d1e-7a55-9c5b-0d6b0a3b7c11", "label": "laptop", "active": true},
      "target": {"kind": "note"},
      "count": 3
    }
  ],
  "nextCursor": null
}
```

When an agent had to ask first, the entry has a `decision`: `{"answer": "approved", "pendingActionId": "..."}` or
`"rejected"`. Only the user's own session can answer, so a client shows it as "approved by you". A rejected
action has the outcome `denied`.

A field without a value is left out, except `nextCursor`. `actor.kind` is `self`, `member`, `former_member`,
`support` or `system`. Only an entry of the caller has a `via`, so the credential of another person never shows. The
answer has no id of a member or of support staff.

A bad parameter gives `400 validation_failed` with the parameter in `details`. A missing, unknown or unreadable one
is under `query`. A feed or a name that cannot be read gives `503 unavailable`.

### Archived activity

With the [archive of the activity log](../baukit-audit/README.md#the-archive-of-the-activity-log) the feed ends
after 92 days. `activity_archive_routes` lets the user ask for what is older. Mount them only when the product
archives the feeds, and merge `ActivityArchiveOpenApi` too. `ActivityArchiveService::new` takes
`PostgresActivityRequests` and the labels and accounts of `ActivityService`.

| Route | Answer |
|---|---|
| `POST /me/activity/archive-requests` with `{"from", "to"}` | 202 and the request. The period has at most 400 days |
| `GET /me/activity/archive-requests` | the requests of the last 30 days, newest first |
| `GET /me/activity/archive-requests/{id}/result?cursor=` | one page of the result, in the format of `GET /me/activity`. A page can be empty and still have a `nextCursor` |

```json
{
  "id": "5b0c5f0e-6a10-4c55-9c5b-0d6b0a3b7c11",
  "from": "2026-01-01T00:00:00Z",
  "to": "2026-06-01T00:00:00Z",
  "createdAt": "2026-12-20T18:04:11Z",
  "state": "ready",
  "expiresAt": "2026-12-27T18:05:02Z"
}
```

`state` is `queued`, `ready`, `failed` or `expired`. Only `ready` has an `expiresAt`, 7 days after the result was made.

All three are `Access::SessionOnly` in the access table, and the handlers answer 403 to an API token and an agent too.
Do not offer them as MCP tools. These answers have a code of their own:

| Status | Code | Meaning |
|---|---|---|
| 403 | `recent_sign_in_required` | the sign-in is older than 15 minutes. Only the `POST` asks for it. The client signs in again with `prompt=login` |
| 404 | `not_found` | the account has no feed, or no result of the caller opens under this id |
| 409 | `activity_request_open` | another request is not finished |
| 429 | `activity_request_limit` | three requests in 30 days, with `Retry-After`. A failed request does not count |

## Metrics

`data_subject_requests_total{kind,outcome}` counts each request the
authenticated routes start: `kind` is `erasure` or `export`, `outcome` is
`accepted`, `replayed`, `conflict` or `failed`. The intake runs in a
`data subject request` span and logs one line with `kind`, `outcome` and the
operation id. The first `PostgresDataSubjectStore::new` in a process registers
every pair at zero.
