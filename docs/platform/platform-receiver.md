# Platform receiver and entitlement tickets

`baukit-suite/platform` receives service-level hub notifications independently of
peer links. It adds no account, plan, billing or product-specific access rules.
Configure the expected `sourceApp` and event type prefix for the hub. The payload
rules match the mirrored v1 contract; Baukit does not choose a hub name.

## Generate the receiver

Run `baukit new my-product --backend --platform` to generate the receiver,
PostgreSQL migration, free standalone reads, verified hub ticket source, product
handler port and receipt retention. The daily maintenance run
purges receipts, as a job with `--worker` and as a CronJob without it. Add `--auth oidc` for the generated account erasure flow. The generated
`docs/platform.md` describes runtime settings and adoption work. See the [CLI guide](../../cli/README.md#platform-receiver).
Existing products can re-render with `new --into-existing`; review the conflicts
and copy the wiring into their own composition.

## Adopt the receiver

Enable `features = ["platform", "postgres"]` on `baukit-suite`. Copy
`rust/crates/baukit-suite/migrations/004_platform.sql` into the product's next
forward migration. Its SQL is also exported as `platform::PLATFORM_MIGRATION_SQL`.
Run it through the product's migration command before starting the API. It has no
jobs or peer-link migration dependency. The library never runs migrations.

Embed `platform::PlatformConfig` as `platform` in the product settings. Call its
`Validate::validate` implementation from the product settings validator. Construct
`PostgresPlatformInbox::new(pool.clone())` and
`PostgresEntitlementCache::new(pool.clone(), erasures)` with the same database. A product
without sign-in calls `PostgresEntitlementCache::without_accounts(pool.clone())`.

Implement `PlatformEventHandler::handle(&self, event: &PlatformEvent, context:
&mut EventContext<'_>) -> Result<(), PlatformError>`. Match `event.kind()` to get
typed payloads for entitlement, account, erasure, preference, onboarding, family,
organization membership, seat, organization update and credit change events. Use `context.postgres()` for product writes that
must commit with receipt of the event. Return `PlatformError::Unavailable` when
the hub should retry. Return `PlatformError::Invalid` for permanent rejection.
External effects must tolerate retries, including cancellation after a successful
external call. Erasure remains a product handler responsibility. Call
`PostgresEntitlementCache::forget_in_transaction(subject, connection).await?` on
`context.postgres()` during that erasure transaction. Outside a transaction, use
`EntitlementCache::forget(subject).await?`. Both remove every product snapshot and
revision cursor for the subject. A late `entitlements.changed` still pulls a
snapshot. A cache from `PostgresEntitlementCache::new(pool, erasures)` creates no
row for a subject that was ever erased. The event is acknowledged and its receipt is
stored, so the hub does not send it again. A read that asked the hub before the erasure
and ends after it stores nothing either, also in a worker without `with_write_fence`. A cache from `without_accounts` checks
nothing. The erasure has to fence the suite subject:
return it from `ProductErasure::further_subjects` when it differs from the login
subject. A product without `baukit-erasure` checks that the subject still exists
before it forwards to `EntitlementEventHandler::prepare_at`, and before read-through
entitlement calls. A filter inside the wrapped product handler runs too late because
entitlement events bypass it. Report the erasure through the hub
API after product erasure finishes, with
`HubClient::report_erasure(erasure_id, ErasureReport::Completed)`, or
`ErasureReport::Failed { error_code }` when it cannot finish.
See [Erasure completion](#erasure-completion).

### Rows about people in your own handler

The fence of the entitlement cache does not cover the tables of the product. A handler
that stores a row about a person, such as a seat holder, writes it through an
`EventWriteGuard`. Otherwise a late event brings back a row of an erased person.

```rust,ignore
struct ProfileAccounts;

impl SubjectAccounts for ProfileAccounts {
    async fn has_account(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM profiles WHERE suite_subject = $1)")
            .bind(subject)
            .fetch_one(connection)
            .await
    }
}

// guard: EventWriteGuard::new(erasures, ProfileAccounts)
let known_at = event.envelope().occurred_at;
let mut writes = self.guard.lock(context, known_at, &holders).await?;
for holder in &holders {
    let Some(connection) = writes.connection_for(holder)? else {
        continue;
    };
    store_seat(connection, holder).await?;
}
```

`lock` takes the erasure lock of every named person until the receipt commits. A running
erasure ends first. An erasure that starts later waits and then deletes the new rows.
`connection_for` returns `None` for an erased person. Skip that person, write the others
and return `Ok`, so the hub does not send the event again.

- Call `lock` once per event, with all people it names and before you lock a row. Two
  events that name the same people then cannot deadlock.
- `known_at` is the time of the information. Use `occurred_at` for the payload. If
  `prepare_at` asked the hub, take the time from before that call.
- `has_account` looks for a row that only a sign-in creates and that the erasure deletes.
- `connection_for` fails with `PlatformError::Unavailable` for a person that `lock` did not
  name. `unguarded()` gives the connection for deletes and for rows that name no person.
- The erasure has to fence the suite subject, as for the entitlement cache.

A person who comes back gets rows from events that happened after the erasure, once the
account exists again. Events between the erasure and the new sign-in are skipped and
acknowledged. So commit the new profile first, and then pull the current seats from the hub.

A generated platform product without auth has no erasure store. Its postgres crate has
`lock_and_find_erased(connection, &people)`, which takes the lock of the product's own hub
erasure and returns the erased people. Skip those, and delete the rows in `erase_subject`.

Call `settings.platform.receiver(inbox, handler)?`. If it returns `Some(receiver)`,
merge `platform::router(receiver)` into the public router at its root. It exposes
`POST /platform/inbound`. Do not put it behind user-token authentication. HMAC
verification authenticates the raw request bytes with the current or previous
secret. Requests must have one of each signature header, a canonical Unix-second
timestamp within 300 seconds, and `Content-Type: application/json`.
`PlatformReceiver::with_body_limit(bytes)` changes the default 16 KiB limit.
`with_clock(Arc<C>)` takes any `baukit_core::clock::Clock` for tests and returns a
`PlatformReceiver<I, H, C>`.

The inbox calls `PlatformEventHandler::prepare(event)` before opening a receipt
transaction. The receiver forwards its clock through
`PlatformEventHandler::prepare_at(event, now)`, which defaults to `prepare(event)`
for existing handlers. Use that hook when preparation needs time. Its optional
returned handler applies prepared data inside the transaction. Put network calls
in `prepare`; use `handle` for transactional writes. The hub sends an event again when the answer takes too
long. A slow first attempt can then still be in `prepare` after the second one committed the receipt, and a
write there replaces the newer state. The inbox drops what the late attempt prepared, because its receipt is
taken. If a write cannot wait for `handle`, compare a revision under a lock of the row before you store.
A custom inbox must follow the same order. Skipping preparation on an
entitlement event returns `Unavailable` and HTTP 503 so the hub can retry. An inbox
can construct `EventContext::detached()` or
`EventContext::with_postgres(&mut connection)`.
`PlatformOpenApi` describes the endpoint for inclusion in product OpenAPI docs.

### Events for people you do not know

The hub can send `entitlements.changed` for a person who has no account in the product. Wrap the
entitlement handler with `KnownSubjects`, so the product pulls no ticket and stores no row for them:

```rust,ignore
impl KnownSubjectLookup for ProductAccounts {
    async fn is_known(&self, suite_subject: &str) -> Result<bool, PlatformError> {
        self.account_for_subject(suite_subject)
            .await
            .map(|account| account.is_some())
            .map_err(|_| PlatformError::Unavailable)
    }
}

let handler = KnownSubjects::new(Arc::new(accounts), Arc::new(entitlement_handler));
```

`Ok(false)` acknowledges the event, and the hub does not send it again. An error of the lookup
answers 503, and the hub sends the event again. So never turn a store error into `Ok(false)`.
Every other event goes to the wrapped handler. A person who signs in later gets the plan from the
first `Entitlements::current` call. A handler that has nothing left to do can return `Acknowledge`
from `prepare`.

### Organization membership

`HubAccountPlan` caches a member's organization role for
`ORGANIZATION_CACHE_TTL_SECONDS`. Wrap the product's event handler in
`MembershipEvictionHandler::new(plan, next)` so `organization.membership_changed`,
`seat.changed` and `organization.updated` evict the cached role and grant on this
replica. A membership read that was in flight when the event arrived is discarded, not
cached.

The organization's grant sits in the shared `EntitlementCache`, so one replica gets
`organization.updated` for all of them. The handler calls
`EntitlementCache::require_revision` with the event's revision. An older row becomes an
expired one that keeps this revision. A summary that left the hub before the change and
arrives after the event is not stored, and the request that waited for it asks the hub once more.
If the hub still answers an older revision, the request fails with `entitlements_unavailable`.
A custom `EntitlementCache` implements `require_revision` in one atomic step. Do not
implement it as `forget`, because without the revision the late answer is stored again.

Check roles with `require_role(plan, org, subject, role)`; `Billing` does
not satisfy `Member`. `StandaloneAccountPlan::new` takes an
`OrganizationMembership` port. `NoOrganizationMembers` admits nobody.

The PostgreSQL inbox inserts its event receipt and runs the selected handler in
one transaction. Concurrent copies of an event wait for that transaction, then
return success without calling the handler again. Handler failure or cancellation rolls
back both writes and receipt. Reusing an event ID with different raw bytes returns
409. Retain receipts for at least 30 days to match the hub's delivery retention.
For a longer operational replay window, keep them longer. The generated
maintenance run purges them through `baukit_suite::platform::purges`. For another
window, replace that entry with one that calls
`inbox.purge_received_before(Timestamp::now() - SignedDuration::from_hours(30 * 24), 1000).await?`
The run repeats batches until one is not full. The cutoff is
exclusive and the batch must be positive. An index on `received_at` supports the
cleanup. Pruning receipts allows replay. Receipt rows retain only the event ID,
body hash and receipt timestamp.
The memory inbox is a test adapter and loses receipts on restart.

| Response | Hub behavior |
| --- | --- |
| 204 | Applied, duplicate or unknown event type. Stop delivery. |
| 401 | Missing, malformed, stale or invalid signature. Mark receiver for attention. |
| 409 | Event ID reused with changed body. Permanent rejection. |
| 413, 415, 422 | Body too large, wrong content type, or invalid known event. Permanent rejection. |
| 503 | Handler or storage unavailable. Retry. |

A hub sends a product only the events that name this product in `product`, and the
events without a `product`. `EntitlementEventHandler` answers `entitlements.changed`
for another product with 422, which the hub counts as a permanent failure. So a hub
that sends one account's plan changes to all of its products gets one failure per
change from each of the others. It checks `seat.changed` the same way, so your
`PlatformEventHandler` gets only the seat events of its own product.

Unknown types are acknowledged and deduplicated without dispatch. Known payloads
reject unknown fields, nulls, unsupported schemas and mismatched owners through
the mirrored catalog. The envelope `userId` must equal the type's natural key:
`suiteSubject` for every type except `organization.updated`, whose owner is
`organizationId`. Events may be older than seven days because delivery retries
can span longer outages. `occurredAt` cannot exceed the receiver clock by more
than `MAX_EVENT_FUTURE_SECONDS` (300 seconds). The signed attempt timestamp must
still be fresh. `PlatformEventDecoder::new(source_app, event_type_prefix)` also
provides these checks outside the router. Its `decode(body, now)` returns a typed
event; serializing that event preserves the original envelope. Event-kind serde
tags contain the suffix, such as `entitlements.changed`. The catalog is parsed
once per process.

## Refresh and read entitlements

Implement `EntitlementSource::pull(subject, product_id)` using the product's
service credentials and the hub entitlement or ticket endpoint. Return a bound
`EntitlementSnapshot` with the hub revision and an exclusive `valid_until`
deadline. A verified `TicketClaims` converts into a snapshot with `.into()`.
The return type is `Result<EntitlementSnapshot, EntitlementSourceError>`. For an
HTTP error response, return
`EntitlementSourceError::from_hub_response(status.as_u16(), error_code)`.
Only `404 platform_subject_not_found` and `403 account_inactive` map to
`NoEntitlements`. An explicitly absent snapshot also maps to `NoEntitlements`.
Other errors, including `product_unavailable`, `scope_missing`, `product_mismatch`
and an unrelated `404 not_found`, remain failures.
No service credentials belong in a web or mobile client.

Wrap the product handler in `EntitlementEventHandler::new(product_id, cache,
source, product_handler)`. Entitlement events pull current state before opening
the receipt transaction, then store it inside the transaction. Other events go to
the product handler. A pull with the wrong subject or product, or a revision
below the notification, fails and the hub retries. Invalid pull responses also return 503, since the signed
notification itself may be valid. Delayed events cannot overwrite a newer cache
revision.
Equal revisions only replace snapshots when their deadline increases. A cached free
snapshot without features is the exception, see below. Refresh
once a day as well as on events, and pull current state after enabling a receiver
because the hub does not backfill notifications emitted while it was disabled.

`settings.platform.entitlements(cache, Some(source))?` returns the shared
`Entitlements` read API in hub mode. The direct constructor is
`Entitlements::hub(product_id, cache, source)`. `current(subject, now)` reads an
unexpired snapshot. On a miss or expiry, it pulls through the source, validates
the subject, product, revision and deadline, stores the result and reads it back.
Clones of the service share one in-flight pull per subject. Concurrent subjects
do not block each other. A newer revision arriving during the pull wins. When a free and a
paid answer meet in the cache and nobody can tell which one is newer, the read asks the hub
again. After the third answer it returns that one, and the next read asks again.
`has_entitlement(subject, feature, now)` checks a feature key;
`has_tier(subject, tier, now)` compares the tier exactly. Neither method infers a
tier hierarchy. When the source reports `NoEntitlements`, the API caches a
`free` tier with no features for `FREE_CACHE_TTL_SECONDS` (60 seconds). It takes the
revision after that of a cached paid snapshot, so a paid answer that was under way
cannot replace it, and keeps the revision of a cached free one. A missing hub
snapshot therefore grants the free tier on first use. Other source or storage failures fail closed: the read returns
an error and never serves an expired paid grant or silently substitutes free.
Expired rows retain revision cursors so older grants cannot return.
`EntitlementCache::revision(subject, product_id)` reads that cursor without
returning an expired grant.

The hub counts its revision per account and does not count these free answers, so a
cached free snapshot can have a higher revision than the hub's next plan. The hub's
answer therefore replaces it at any revision when the pull began after the snapshot
was stored and nothing else was stored since.

### Implement `store_after` in your own cache

`store_after` and `store_after_in_context` of `EntitlementCache` have defaults that call
`store`, so a cache of your own still compiles. Two things then go wrong. An account that
buys after free answers stays without its plan until the hub's revision passes the cached
one. Reads answer 503, and the receiver rejects `entitlements.changed`. And an account whose
plan ended keeps it until the ticket expires, up to 7 days, when a paid answer that was
under way arrives after the free one. Implement both methods when you implement the trait. A
wrapper around another cache passes both calls and `stored` on.

Both take `seen`, the row that `stored` returned before the pull, and the new `snapshot`.
`stored` returns the row with its `RowVersion`. Every write gives the row a new version, also a
write that repeats the content, and so does an insert after a delete. Build one with
`RowVersion::from_token`, for example from a counter or a random value in a column of your table.
A version is only valid during one hub call, so don't keep it anywhere else.
Call a row free when its tier is `free` and it has no features. Call the snapshot newer when
its revision is higher, or equal with a later `valid_until`. The stored row is unchanged when
it has the version of `seen`. Write in one statement by these rules, in this order:

1. When there is no stored row, insert the snapshot.
2. When the stored row is unchanged and free, write the snapshot at any revision, also when it
   equals the row.
3. When the snapshot is newer, and the stored row is unchanged or both are free or both are
   paid, write the snapshot.
4. When the stored row is not unchanged, and it or the snapshot is free, write a contested
   row: tier `free`, no features, the higher of the two revisions, no `grace_until`, and the
   `valid_until` -1.
5. Otherwise change nothing.

A free answer has no revision of its own. When it meets a paid answer in a row that the pull
has not seen, the cache cannot tell a plan that ended from one that was just bought. The
contested row is expired, so the next read asks the hub, and rule 2 lets that answer in. The
order comes from rule 2 alone: a pull that began with the stored row is newer than the row.
No rule compares the clocks of two processes. `Entitlements` recognizes a contested row by its
negative `valid_until`.

Don't compare the content of the row instead of a version. A free row can get the same content
again after a paid answer, for example when the hub says "no entitlements" twice in one second.
A pull that began with the first row would take the second one for it, and its held paid answer
would replace the newer free one.

`store` and `store_in_context` don't say what the caller saw. They write a newer snapshot and
never leave a contested row.

`PostgresEntitlementCache` puts the rules in its upsert. `unchanged`, `newer` and `replaces`
stand for the conditions below it:

```text
INSERT INTO platform_entitlement_cache AS cached
  (subject, product_id, tier, features, revision, valid_until, grace_until)
VALUES ($1, $2, $3, $4, $5, $6, $7)
ON CONFLICT (subject, product_id) DO UPDATE
SET (tier, features, revision, valid_until, grace_until) = (
      SELECT $3::text, $4::jsonb, $5::bigint, $6::bigint, $7::bigint WHERE replaces
      UNION ALL
      SELECT 'free', '[]'::jsonb, GREATEST(cached.revision, $5), $11::bigint, NULL
      WHERE NOT replaces),
    updated_at = now()
WHERE replaces OR ($9 AND NOT unchanged AND (cached_free OR $10))

cached_free: cached.tier = 'free' AND cached.features = '[]'::jsonb
unchanged:   cached.xmin::text IS NOT DISTINCT FROM $8::text
newer:       cached.revision < $5 OR (cached.revision = $5 AND cached.valid_until < $6)
replaces:    (unchanged AND cached_free)
             OR (newer AND (NOT $9 OR unchanged OR cached_free = $10))
```

The version is `xmin`, the transaction that wrote the row, so the table needs no column for it.
Reading `xmin` needs `SELECT` on the whole table. Grant the application login that, not single
columns. `$8` is the version of `seen`, `NULL` when `seen` is `None`. `$9` is true for
`store_after` and false for `store`. `$10` is true when the snapshot is free. `$11` is -1.
Read the version outside the transaction that stores the answer, because two writes of one
transaction have the same `xmin`. Don't read the row and compare in Rust, because another replica can
write between the two steps. `store_after_in_context` runs the same statement on
`context.postgres()`, so the row commits with the receipt, and calls `store_after` when the
context has no connection.

`check_entitlement_cache_conformance` in `baukit-test` (feature `platform-conformance`)
runs both methods through a purchase after a free row with a higher revision, through free
and paid answers that arrive late, and through pairs of answers that began without a row. It also
brings a row back to the same content while a pull is held. A cache that lets the revision
decide between a free and a paid answer fails it, and so does one that compares the content of
the row:

```rust,ignore
let mut connection = pool.acquire().await?;
let mut context = EventContext::with_postgres(&mut connection);
check_entitlement_cache_conformance(&cache, &mut context, "subject", "product").await?;
```

Without `hub_issuer`, the same API returns `standalone_default` for every subject
and makes no hub calls. Use `settings.platform.entitlements(cache, None)?`. Set
its tier and feature keys to the product's desired self-hosted policy. The library
default is `free` with no feature keys.

## Serve the account plan

`AccountPlan` is the port every product gates on. Pick one adapter in the binary crate:

- `StandaloneAccountPlan::new(product_id, StandaloneEntitlements)` returns the configured tier and features for every subject. Credits read as an empty wallet, because standalone actions cost nothing.
- `HubAccountPlan::new(product_id, VerifiedTicketSource::new(Arc::new(PlatformTicketSource::new(hub)), verifier), cache, credits, plans_url)?` fetches a ticket through `POST /platform/v1/entitlements/tickets` with `includeBilling: true`, verifies it and stores the snapshot. `plans_url` is the hub web `/plans` page and must be an absolute HTTP(S) URL. `VerifiedTicketSource` also implements `EntitlementSource`, so the same value feeds `EntitlementEventHandler`.

`refresh(subject)` verifies a fresh ticket. `current(subject)` reads through the entitlement cache and is the one to use for request gating. `require_feature(&plan, subject, "product.feature")` returns the entitlement or a `PlanError`.

Mount `account_plan_router(plan)` under the API prefix. The authentication layer inserts `PlanSubject(Some(suite_subject))` as a request extension, or `PlanSubject(None)` when the session has no suite link. The router serves:

| Route | Body |
| --- | --- |
| `GET /me/entitlement` | `{mode: "hub" \| "standalone", suiteSubject, tier, features, revision, plansUrl \| null, billing \| null}` |
| `GET /me/credits` | the bucketed `CreditBalance` |

`AccountPlanOpenApi` documents both routes for the product's OpenAPI document. Every product returns the same errors:

| Code | Status | When |
| --- | --- | --- |
| `suite_identity_missing` | 403 | the session has no suite subject |
| `entitlements_unavailable` | 503, `Retry-After: 5` | the ticket, JWKS or cache read failed |
| `credits_unavailable` | 503, `Retry-After: 5` | the wallet read failed |
| `feature_not_entitled` | 403, `details.feature` | `require_feature` found the plan without the key |

Gating fails closed. A failed read is `unavailable`, never a grant and never the free tier, so clients show a retry instead of a paywall. `NoEntitlements` from the hub is the free tier, as in `Entitlements`.

`billing` comes from the ticket's claim. `PlatformTicketSource` asks for it with `includeBilling: true`, which needs a hub that issues the `billing` claim. `GET /me/entitlement` always calls `refresh`, so every read carries the current claim and a web or store subscriber never sees a purchase offer. The cache does not keep `billing`, and `current` returns `null`, because request gating only checks feature keys. Read `billing` from `refresh`, never from `current`.

### Organizations as subjects

A request can act for a hub organization instead of the account's own plan. `require_feature(&plan, subject, key)` takes a `FeatureSubject`:

| Subject | Checked against |
| --- | --- |
| `Account(Option<suite_subject>)`, or `Some(subject)` / `None` | the account's plan, as above |
| `Member { organization_id, suite_subject }` | the organization's grant, once the hub confirms the account can use the product there |
| `Organization(organization_id)` | the organization's grant, for an API token or worker the organization owns; no suite subject |

A request names its organization with the `X-Organization-Id` header (`ORGANIZATION_HEADER`), a UUID. `FeatureSubject` is an Axum extractor: a `PlanOrganization(id)` extension, which the authentication layer inserts for an organization-owned token, gives `Organization`; otherwise the header and `PlanSubject` give `Member`; without the header, `PlanSubject` gives `Account`. A worker builds `FeatureSubject::Organization(id)` itself. A member's own plan never applies to an organization request, and an organization's grant never applies to the account's own requests.

Enable it with `HubAccountPlan::new(...)?.with_organizations(Arc::new(HubOrganizations::new(hub)))`, which needs `organizations:read`. The grant is the hub's `GET /platform/v1/organizations/{id}` summary: its `tier` and `features`, which the hub derives from the plan's `organizationProducts`, and no features while the organization is suspended. The kit stores it in the `EntitlementCache` under the subject `organization_cache_subject(id)` (`organization:<id>`) for `ORGANIZATION_CACHE_TTL_SECONDS` (60). The 60 seconds start when the answer arrives. Without an `organization.updated` event, a lost grant therefore applies after at most 60 seconds plus the time the hub call took. With `MembershipEvictionHandler` it applies on every replica once one of them has handled the event. Membership comes from paging `GET /platform/v1/accounts/{suiteSubject}/organizations`; the kit keeps a confirmed membership in memory for the same 60 seconds and never caches a refusal. `StandaloneAccountPlan` gives every organization the configured grant and leaves membership to the product's authentication. Without `with_organizations`, and in `AccountPlan` implementations that don't override the organization methods, every organization subject answers `organization_not_accessible`.

`GET /me/entitlement` with `X-Organization-Id` returns the organization's plan to a member: `suiteSubject` is the member, `organization` is `{organizationId, name}`, and `plansUrl` and `billing` are null, because members never buy for the organization. The account body omits `organization`. `GET /me/credits` ignores the header.

| Code | Status | When |
| --- | --- | --- |
| `organization_not_accessible` | 403 | the organization is unknown or invisible to the product, the account is not a member, or an organization token names another organization. All three answer the same body, and the kit checks membership before it reads the organization, so a non-member learns nothing about whether it exists |
| `organization_id_invalid` | 400 | `X-Organization-Id` is not a UUID |
| `feature_not_entitled` | 403, `details.feature` | the organization's grant lacks the key |
| `entitlements_unavailable` | 503, `Retry-After: 5` | the summary, membership or cache read failed |

### Check feature keys against the hub catalog

`fixtures/plans/v1/catalog.json` is a recorded copy of the hub plan catalog; its README names the hub commit. A product contract test copies it and calls `assert_feature_keys_match(catalog, "example", EXAMPLE_FEATURE_KEYS)`, which panics with both lists when the product declares a key the catalog lacks or the catalog grants a key the product never checks. A plan grants keys through `includedProducts` and, for business plans, `organizationProducts`; the helpers count both, so a key granted only to organizations, such as `example.trainer`, must be declared too. `feature_key_drift` returns the same lists as `FeatureKeyDrift` for a custom assertion. Web and mobile code use `assertFeatureKeysMatch(catalog, productId, keys)`, `featureKeyDrift` and `catalogFeatureKeys` from `@baukit/suite-client` with the parsed JSON of the same file.

## Call the hub API

`HubClient` calls the hub's `/platform/v1` routes with the product's
`platform-<product>` service client. Embed `HubClientConfig` in the product
settings, for example as `platform_client`, and call its `Validate`
implementation. `HubClient::new(&settings.platform_client, &product_id, client)`
takes a `baukit_egress::GuardedClient` built with
`EgressOptions::with_error_body_limit`, so hub error codes reach typed errors.
Construction fails without it.

Configure one of two credential modes. Validation rejects a config with
neither and a config with both.

- `token`: a hub-issued `sbsvc_` platform service token, created with the
  hub's `service-token create` and replaced with `rotate` or `revoke`. The
  client sends it as the bearer on every request. It never calls a token
  endpoint and never refreshes. A 401 returns `HubError::Unauthorized` with no
  retry. Each request uses the current value, so a token rotated in the
  secrets directory needs no restart.
- `token_url`, `client_auth` and optionally `client_id`: client credentials,
  described below. New products use `token`.

In client-credentials mode the client requests a token from `token_url` with `grant_type=client_credentials`,
the client ID and the credential of `client_auth`, and keeps it in memory.
`client_auth.method` is `client_secret_basic`, `client_secret_post` or
`client_assertion_file`; the `baukit-auth` README describes them. The client
reads no discovery document, so a method that the server does not accept fails
the first token request. Clones share the
cache, and one token request serves concurrent callers. The cached token is
replaced `TOKEN_REFRESH_MARGIN` (30 seconds) before `expires_in` elapses, or at
half its lifetime when that is shorter. A 401 from the API drops that token,
fetches a new one and repeats the request once. A second 401 returns
`HubError::Unauthorized`, as does a token endpoint that refuses the credentials.
The service token and the secret are `LiveSecret` values, so settings debug
output redacts them. No
error variant carries a URL, token or secret. `get_json` and `post_json` are
available for other platform routes; use `post_json` only on idempotent routes,
because client-credentials mode repeats a request after a 401.

`HubError::Unavailable` covers transport failures, timeouts, 408, 429 and 5xx.
`InvalidResponse` means a 2xx body that breaks the contract. Other statuses
return `Rejected { status, code }` with the Baukit error envelope code.

### Erasure completion

The product sends this once the erasure transaction committed:

```text
POST <api_url>/platform/v1/erasures/{erasureId}/receipts
Authorization: Bearer <service token>
Content-Type: application/json

{"state": "completed"}
```

A product that cannot erase the data sends `{"state": "failed", "errorCode": "<code>"}`
instead, with `ErasureReport::Failed { error_code }`. The body has no other fields. The
service token names the product, and the route requires the `erasure:report` scope.

`erasureId` is the `erasure_id` of the `erasure.requested` event. The path carries no
suite subject, because the product no longer holds it once the erasure ran. The hub
resolves the subject from the erasure id it issued.

The hub answers:

- 200 with the receipt it holds for this product, `{"productId", "state", "errorCode",
  "reportedAt"}`. `report_erasure` returns it as `ErasureReceipt`. A repeated report of
  the same erasure gets 200 too, so a retry after a lost answer is safe.
- 401 when the token is missing or invalid. `HubClient` refreshes a
  client-credentials token once and retries, because the contract makes the
  report idempotent.
- 403 when the token lacks `erasure:report` or the erasure belongs to another product,
  404 when the erasure id is unknown, and 409 when the hub already finalized the erasure
  or holds a different report. These are permanent `HubError::Rejected`.
- 429 or 5xx when it cannot accept the report now. `HubError::Unavailable`; retry later.

`deliver_erasure_receipt(&hub, erasure_id, report)` sends the report and returns what the handler of
`account.erasure_requested` returns. Call it in `prepare`, after the erasure committed:

```rust,ignore
match self.erase(&request.suite_subject).await? {
    Erasure::Completed => {
        deliver_erasure_receipt(&self.hub, request.erasure_id, ErasureReport::Completed).await?;
        Ok(Some(Acknowledge))
    }
    Erasure::Pending => Err(PlatformError::Unavailable),
    Erasure::Failed => {
        let report = ErasureReport::Failed { error_code: "erasure_failed" };
        deliver_erasure_receipt(&self.hub, request.erasure_id, report).await?;
        Err(PlatformError::Unavailable)
    }
}
```

- `Ok` means that the hub holds the completed report, or that an operator closed the erasure without
  it. That includes a 409 with `erasure_finalized` or `erasure_receipt_conflict`. A process that dies
  after the delivery and before the receipt of the event reports again, and the hub may have closed
  the erasure in the meantime.
- Every other refusal is logged as an error and returns `Unavailable`. The hub sends the event again
  until its attempts are used up. Alert on that log line.
- A `Failed` report always returns `Unavailable`, also when the hub took it. The hub sends the event
  again and the product repeats the erasure.

The pinned contract is `fixtures/platform-api/v1/openapi.json`, operation `erasure_receipt`.

### Notification preferences

`HubPreferences::new(hub).read(suite_subject, min_revision)` reads
`GET /platform/v1/preferences/{suiteSubject}` and needs the `preferences:read` scope. Pass the revision
of the `preferences.changed` event, or 0 for a read without an event. It returns `AccountPreferences`
with the quiet hours, the push switch of the calling product and the revision of the answer.

- `Ok(None)` only for a 404 with `platform_subject_not_found`: the person is unknown, erased or never
  used the product.
- `PlatformError::Unavailable` when the answer is older than the event, breaks the contract or does not
  arrive. The hub then sends the event again.
- `push` is `None` when the account never set the switch. The product's own setting then counts.

Store the answer with the revision it carries, never with the revision of the event, and only over a
lower stored revision. The table stays in the product.

### Credits

The `Credits` port has `reserve(subject, amount, idempotency_key)`,
`settle(reservation_id, actual_amount)`, `release(reservation_id)` and
`balance(subject)`. The hub always spends the calling product's wallet. Name the
product's credit actions and keep each action's cost in product configuration,
such as `limits.json`, defaulting to zero. A zero amount returns
`CreditHold::Free` and makes no ledger call. A paid amount returns
`CreditHold::Reserved(reservation)`. A repeat with the same key and amount
returns the first reservation while it is pending, so retries are safe.

`settings.platform.credits(Some(hub))?` returns `HubCredits` in hub mode and
`ZeroCostCredits` in standalone mode, where `hub` may be `None`. `ZeroCostCredits`
accepts every zero-cost action. A configured cost fails with
`CreditsError::WalletUnknown`, because a standalone product has no wallet. Its
balance is zero, and settle and release return `ReservationNotFound`.
`HubCredits` needs the `credits:read` and `credits:spend` scopes. It rejects a
response for another wallet, subject, reservation or amount as
`HubError::InvalidResponse`.

| Hub response | `CreditsError` |
| --- | --- |
| 409 `credits_insufficient` | `Insufficient` |
| 409 `credits_idempotency_conflict` | `IdempotencyConflict` |
| 409 `credits_reservation_expired` | `ReservationExpired` |
| 404 `credits_reservation_not_found` | `ReservationNotFound` |
| 404 `credits_wallet_unknown` | `WalletUnknown` |
| 400 `credits_amount_invalid` | `AmountInvalid` |
| 400 `credits_idempotency_key_invalid` | `IdempotencyKeyInvalid` |
| 404 `platform_subject_not_found` | `SubjectNotFound` |
| 403 `account_inactive` | `AccountInactive` |
| 503 `platform_credits_unavailable`, other 5xx, 408, 429, transport | `Unavailable` |
| No request sent: open breaker, busy client or token cooldown | `CoolingDown { retry_after }` |
| Repeated `reserve`, hold is `settled` | `AlreadySettled { charged }` |
| Repeated `reserve`, hold is `released` | `AlreadyReleased` |
| Repeated `reserve`, hold is `expired` | `ReservationExpired` |
| Anything else | `Hub(HubError)` |

#### A daily spending limit

A user can limit what an API token or an OAuth client spends on one day in UTC. The hub does not know this
limit. The product checks it before each `reserve`, with one operation ID for all three steps:

1. In one transaction, write the row of the operation and call
   [`Caller::reserve_spend`](../../rust/crates/baukit-auth/README.md#daily-spending-limit) with the credits to reserve.
   It counts them, or answers 429 `grant_limit_reached`, and then nothing reaches the hub.
2. Call `Credits::reserve` with the operation ID as the idempotency key.
3. When the hub refuses for good, or you release the hold, store that and call `return_spend` in one transaction.
   The credits go back to the day on which they were counted, once.

Keep the row of the operation until step 2 has an answer. A crash after step 1 leaves the credits counted, and a
job that finds the open row repeats step 2 with the same ID, or releases the hold and does step 3. Until then the
limit is too strict, never too loose. After `Unavailable` repeat step 2 and return nothing yet.

A settled hold keeps its counted credits, also when it charged less. A session has no limit and counts nothing, so
the same code serves it.

#### Settle first or run first

Give each press of the user a fresh key. Reserve, then write the job row and the reservation ID in one
transaction. If the job is not written, release the hold. Then choose one of two orders:

| Order | What the worker does | What it costs |
| --- | --- | --- |
| Settle first | Repeats `settle` until the hub answers, and only then runs the job. | A hub outage delays the job. A job that fails for good is already paid, and the hub refuses to release a settled hold, so let the user repeat it on the same job row without a new reservation. |
| Run first | Runs the job, stores the result and the open settle in one transaction, and repeats `settle` until the hub answers. | A hub outage delays only the charge. If the hold expires before the hub gets the settle, that run stays unpaid. |

Choose settle first when an unpaid run costs too much. Choose run first when the user should not wait for
the hub, or when the amount is known only after the run. When you run first:

- Check for a stored result before each run. A second delivery that finds one only repeats the open settle, so at
  most one run per hold is unpaid.
- Store the hub's answer on the job row. A paid job needs no second settle.
- Never throw away a finished result because a settle failed. Deliver it and keep the settle open.

[The CreditSpend model](../../models/CreditSpend/README.md) checks both orders and explains why run first cannot
close the unpaid run.

#### Repeats and answers to the client

`CreditsError::Unavailable` says that no usable answer came. The hub may have done the work. What to do
depends on the call that failed, so use two error codes in the product's API.

| Call | Repeat it with | What is known | Answer to the client |
| --- | --- | --- | --- |
| `reserve` | the same key and amount | Nothing ran and nothing is charged. A hold may exist. | An error that says so and allows a new press. The new press is a new request with a new key. |
| `settle` | the stored reservation ID and the same amount | The charge is unknown. | The result if the job ran, otherwise "in progress". Never an error that invites a new press, because that would reserve and charge again. The key stays. |

- **A reserve without an answer is not a final failure.** Store the key before the call and repeat it. If the user has
  already got an error, repeat it in the background and release the hold that comes back. Otherwise the credits stay
  held until the hub's sweep expires the hold.
- **`CoolingDown`** means that the client sent nothing for this call, because earlier ones failed. Repeat it after
  `retry_after` with the same key. An earlier call with that key may still have reached the hub.
- **`AlreadySettled { charged }` from `reserve`** means that the user paid `charged` credits for this key. Deliver the result of the
  first run and do not reserve again. **`AlreadyReleased`** means that the user paid nothing. The next press needs a new key.
- **A refused reserve is final for its key.** After `Insufficient`, a new press needs a new key. Do not store the refusal as the
  answer to later presses, because the user may have bought credits since.
- **`ReservationExpired` from `settle`** ends the repeats. If the job has not run, drop it, and the next press starts again. If it
  ran, keep the result, mark the settle as unpaid and do not reserve again.
- **`IdempotencyConflict` from `settle`** means that the hold was released or settled with another amount. Keep the
  result and report the conflict as a bug.
- **`Hub(_)` from `settle`**, such as an invalid response or a refused token, does not say whether the hub charged. Keep the
  settle open and alert.

Amounts above `MAX_CREDIT_AMOUNT` (2^53 - 1) fail locally with `AmountInvalid`.
The balance `revision` counts `credits.changed` events. Plain reserve, settle and
release calls do not emit one. On `PlatformEventKind::CreditsChanged`, call
`balance` before the receipt transaction if the product caches balances.

`CreditBalance` follows the hub's bucketed balance:

```json
{"suiteSubject":"suite-dev|alice","wallet":"example","revision":3,"total":160,"grant":{"available":110,"expiresAt":1780272000},"packs":[{"available":50,"expiresAt":1804636800}]}
```

`total` is what a reserve can take now: `grant.available` plus every pack.
`grant` covers pools, rollover, the own or free grant and extra credits, and its
`expires_at` is `None` when the bucket is empty. `packs` lists each lot's
`available` and `expires_at`, earliest expiry first, which is the order a spend
takes them. Show `total` as the spendable balance and the expiries next to it.
A hub before C21 sends `available`, `pools`, `grant.granted`, `grant.used` and
`packs[].remaining`, which `balance` rejects as `HubError::InvalidResponse`.

### Organizations

`HubOrganizations::new(hub)` implements `OrganizationDirectory::summary(id)` with
`GET /platform/v1/organizations/{id}` and the `organizations:read` scope.
`OrganizationSummary` holds the display `name`, `status`, the caller product's
`tier`, `features`, `paid_quantity` (`None` without a seat limit),
`assigned_seats`, `revision`, and `sso_connection_active` and
`directory_sync_active`, which say whether the organization has an active
WorkOS SSO connection and directory sync. `name` is `None` from a hub that does not
send it. Membership products have no seats, so `assigned_seats` is 0
for them.
An unknown or invisible organization returns `OrganizationError::NotFound`. A
summary for another organization or product is `HubError::InvalidResponse`.
`organization.updated` carries only `organizationId` and `revision`, so read the
summary for current values when it arrives. `MembershipEvictionHandler` does this for
the cached grant.

`HubOrganizations::members(id, cursor)` reads one page of the members who can
use the calling product. For a business product these are the seat holders. For
a membership product every active member counts. The route is
`GET /platform/v1/organizations/{id}/members?product=<caller>&cursor=<cursor>`.
The product comes from the hub client. Start with `None` and pass each
`next_cursor` until it is `None`:

```rust
let mut cursor = None;
loop {
    let page = organizations.members(id, cursor.as_deref()).await?;
    store_seats(page.items);
    cursor = page.next_cursor;
    if cursor.is_none() {
        break;
    }
}
```

Each `OrganizationMember` has `suite_subject` and `account_role` (`owner`,
`admin`, `billing` or `member`). A malformed or foreign cursor returns
`HubError::Rejected` with code `invalid_pagination`.

`HubOrganizations::organizations_for_subject(suite_subject, cursor)` lists the
organizations where one subject can use the calling product,
`GET /platform/v1/accounts/{suiteSubject}/organizations?product=<caller>&cursor=<cursor>`.
It needs a hub that serves this route. The client percent-encodes the
subject, so `suite-dev|alice` goes out as `suite-dev%7Calice`. Each
`SubjectOrganization` has `organization_id` and the subject's `account_role`.
Pages sort by organization ID and follow `next_cursor` like `members`. An
unknown subject gets an empty page, not an error. A 401 after the token refresh
is `HubError::Unauthorized`, a missing scope or a foreign product is
`HubError::Rejected` with status 403, a bad cursor is `HubError::Rejected` with
`invalid_pagination`, and 408, 429 and 5xx map to `OrganizationError::Unavailable`.

To keep all members in your database, use [`member_copy`](member-copy.md) instead of a loop like the one above. Events
and pages overtake each other, and the module stores them in the right order.

For other routes with query parameters, call
`hub.get_json_with_query(&segments, &[(name, value)])`. Names and values are
form-encoded in the given order, path segments are percent-encoded as in
`get_json`, and an empty slice sends no `?`. The call uses the same cached token,
single 401 retry and `HubError` mapping, so a product needs no client-credentials
token fetch of its own.

The contract tests in `tests/platform_hub.rs` serve the recorded hub bodies from
[`fixtures/platform-api/v1`](../../fixtures/platform-api/README.md) on a local mock
server. `@baukit/suite-client` exports the matching `CreditBalance`,
`CreditReservation`, `OrganizationSummary` and `PlatformEventPayloads` types.

## Verify tickets

Construct `TicketVerifier` through `settings.platform.ticket_verifier(client)?`
with a `baukit_egress::GuardedClient`. Its address policy controls public, loopback
or explicitly allowed private-network JWKS access. Redirects are rejected and
network deadlines and response size limits come from that client. The verifier
also rejects JWKS bodies above 64 KiB and sets above 64 keys.

`verify(ticket).await` checks Ed25519, key metadata, the exact issuer and product
audience, the claim schema and a seven-day maximum lifetime. `verify_at(ticket,
now)` accepts an explicit Unix-second clock. Expiry is exclusive with no allowance;
`iat` may be at most 60 seconds ahead. Revisions cannot exceed 2^53 - 1, matching
the TypeScript verifier. Verify that the returned `sub` is the subject requesting
access before storing or using the result.

Keys are cached by `kid` for 300 seconds. An unknown key triggers a refresh even
while the cache is fresh. Unknown-key refreshes have a shared five-second cooldown
and concurrent refreshes share a lock. Verification of fresh cached keys does
not wait for a network refresh. Failed fetches also have a five-second
cooldown. An unavailable JWKS never extends the cache lifetime. The stable ticket
errors are `ticket_invalid`, `ticket_expired`, `ticket_wrong_audience` and
`ticket_keys_unavailable`. `verify_ticket(ticket, jwks, issuer, audience, now)`
provides the same checks offline with trusted keys. `TicketJwksSource` permits a
product-owned key source or a test double.

For web and React Native:

```ts
import { verifyTicket } from '@baukit/suite-client/entitlements';

const claims = verifyTicket(ticket, trustedJwks, {
  issuer: configuredHubIssuer,
  audience: productId,
  now: Math.floor(Date.now() / 1000),
});
if (claims.sub !== currentSuiteSubject) throw new Error('ticket subject mismatch');
```

The client verifier is synchronous and offline. Products fetch or embed trusted
public keys and own refresh and persistence. It uses `@noble/curves` 1.9.7, already
present in the workspace lockfile, for pure JavaScript Ed25519 and SHA-512. The
[upstream release](https://github.com/paulmillr/noble-curves/releases/tag/1.9.7)
predates this change by more than two weeks. It needs neither WebCrypto Ed25519 nor
Node globals, `atob`, `TextEncoder` or `TextDecoder`, so the same implementation can
run on Hermes. Both languages run the hub's positive and negative ticket fixtures.

Tickets may carry the optional `billing` claim: `{channel, soldBy?, manageUrl?}`. `channel` is `web`, `app_store`, `play_store`, `family`, `organization` or `promo`. `soldBy` names the product that sold a store plan and appears only for `app_store` and `play_store`. `manageUrl` is an absolute HTTP(S) URL and appears only for `web`. Both verifiers reject a ticket whose claim breaks these rules, has unknown fields or is `null`. `fixtures/entitlement-tickets/v1/billing-vectors.json` holds the shared vectors.

## Configure and deploy

With product prefix `APP`, these settings load through `baukit-config`:

| Environment key | Meaning |
| --- | --- |
| `APP__PLATFORM__HUB_ISSUER` | Exact ticket issuer. Absent selects standalone mode. |
| `APP__PLATFORM__JWKS_URL` | Explicit hub public-key endpoint. Required in hub mode. |
| `APP__PLATFORM__PRODUCT_ID` | Product audience. Required in hub mode. |
| `APP__PLATFORM__SOURCE_APP` | Expected envelope `sourceApp` and `X-Suite-Source`. Required in hub mode. |
| `APP__PLATFORM__EVENT_TYPE_PREFIX` | Optional event prefix when it differs from `source_app`. |
| `APP__PLATFORM__RECEIVER_SECRET` | Current receiver HMAC secret, held as a `LiveSecret`. |
| `APP__PLATFORM__PREVIOUS_RECEIVER_SECRET` | HMAC secret the receiver also accepts. Outside a rotation it equals the current one. |
| `APP__PLATFORM__STANDALONE_DEFAULT__TIER` | Default standalone tier, initially `free`. |
| `APP__PLATFORM_CLIENT__API_URL` | Hub API base URL, when embedded as `platform_client`. |
| `APP__PLATFORM_CLIENT__TOKEN` | Hub `sbsvc_` platform service token. Server-side only, from the secret store. Excludes the keys below. |
| `APP__PLATFORM_CLIENT__TOKEN_URL` | Client-credentials mode only. Hub token endpoint. |
| `APP__PLATFORM_CLIENT__CLIENT_ID` | Client-credentials mode only. Optional. Defaults to `platform-<product_id>`. |
| `APP__PLATFORM_CLIENT__CLIENT_AUTH__METHOD` | Client-credentials mode only. `client_secret_basic`, `client_secret_post` or `client_assertion_file`. |
| `APP__PLATFORM_CLIENT__CLIENT_AUTH__CLIENT_SECRET` | With one of the two secret methods. Service client secret. Server-side only. |
| `APP__PLATFORM_CLIENT__CLIENT_AUTH__PATH` | With `client_assertion_file`. Path of the token file. |

Configure `standalone_default.features` as an array in the product settings file.
Partial hub settings fail validation. No secret value appears in settings debug
output.

The receiver reads both secrets on every request. When they come from mounted files and the process
runs `baukit_runtime::reload_secrets`, a rotation needs no restart:

1. Keep both keys in the Secret at all times. Outside a rotation they hold the same value. A file
   that did not exist at startup has no effect until a restart.
2. Write the new value to the current key and the old one to the previous key, in one update.
3. Wait until every API pod has counted a reload in `secret_reloads_total{outcome="changed"}`, then
   let the hub sign with the new value.
4. After in-flight attempts and the timestamp window have drained, write the new value to the
   previous key too. The old value stops working.

The Helm chart reads the receiver secret from an existing Kubernetes Secret. With
`config.secretDelivery: files` the API, worker and migration get it as a mounted file. With `env`
only the API gets it:

```yaml
config:
  overrides:
    PLATFORM__HUB_ISSUER: https://hub.example
    PLATFORM__JWKS_URL: https://hub.example/keys.json
    PLATFORM__PRODUCT_ID: alpha
    PLATFORM__SOURCE_APP: identity_hub
platform:
  receiverSecretRef:
    name: alpha-platform-receiver
    key: current
    previousKey: previous
```

`previousKey` is optional. Without it the product accepts one secret only, and a rotation refuses
events until hub and product use the same value. Create that Secret through the deployment's secret
manager. The chart stores references only. Add network-policy egress to the hub
and expose `/platform/inbound` through the product ingress. Products may instead
use `config.existingSecretRefs` with fully prefixed environment keys.
