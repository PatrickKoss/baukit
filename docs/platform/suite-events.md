# Suite events

Domain and ports crates can depend on `baukit-suite` with `default-features = false`
for peer metadata, catalogs, payload validation, link protocol and serde contracts.
SQLx connection ports and stores require `postgres`. Services require `runtime`,
which enables `postgres`. Enable `http`, `jobs` and `delivery` in the product's
adapter crate to add the router, worker handler and guarded peer client.
See the [crate feature table](../../rust/crates/baukit-suite/README.md#features).

`baukit-suite` links two apps for one user with an OAuth-style code flow and
PKCE S256. Each link has a sealed HMAC secret. Domain writes enqueue signed
events through `baukit-jobs`; receivers verify, validate, deduplicate and apply
them in one transaction. `@baukit/suite-client` supplies the client behavior.
Products own their event types, payload structs, reward rules and UI.

## Protocol

The initiator creates a request with its return URL and client nonce. The
server stores a hashed state and sealed PKCE verifier, then returns the peer's
authorize URL. The authorize page checks the account hint, asks for consent
or approves a matching account, and issues a short-lived code. The callback
checks `from`, relays the code to the recorded return URL and echoes the client
nonce. `start` accepts only two return URLs: `<public web URL>/suite/linked`
and `<scheme>://suite/linked`, where `scheme` is the own app's entry in
`peers.json`. With `suite.allow_dev_scheme = true` it also accepts
`<scheme>-dev://suite/linked`, the scheme the template's `dev` build variant
registers. The flag defaults to false and stays off in lab and production, and
the registry ignores it when another peer's scheme is `<scheme>-dev`. Any other scheme, host or path returns
`suite_return_url_invalid`. Only the initiating owner can complete the request. Completion exchanges
the code, verifier, initiator link id and secret with the peer outside the
database transaction, then commits the link and its initial replay.

Requests last ten minutes; codes last one minute. Completion and exchange
retries return the recorded link. Exchange retries must still match the code,
verifier, subjects and initiator link id. A new start supersedes an open request.
Reconnect revokes the old link on both sides. A signed revoke tells the peer to
stop using the link.

Suite subjects have the form `{identity_domain}|{claim}`. The product constructs
them from the authenticated principal with `suite_subject`. Equal domains with
different subjects fail with `suite_link_account_mismatch`. Different domains or an
absent subject store a null shared subject. Never accept a subject from a client
request as authenticated identity.

Events use `baukit_events::EventEnvelope` v1, including `sourceApp`. IDs are
UUIDv5 under `SUITE_EVENT_NAMESPACE`, using `{type}:{natural_key}`. A product's
live and replay builders must use the same natural key, time precision and
payload. PostgreSQL stores timestamps at microsecond precision.

The ID does not contain the account or the source app. Two links can therefore send the same ID for different
events. A receiver with a table of its own uses the link ID and the event ID together as the key, as the baukit
inbox does.

Delivery sends these headers over the exact stored envelope bytes:

| Header | Value |
| --- | --- |
| `Content-Type` | `application/json` |
| `X-Suite-Source` | Sender app id |
| `X-Suite-Timestamp` | Unix seconds, re-signed on each attempt |
| `X-Suite-Delivery-Id` | Envelope event id |
| `X-Suite-Signature` | `baukit-webhook-v1` HMAC SHA-256 signature |
| `X-Suite-Replay` | `1` for replay, omitted for live delivery |

The signature covers the timestamp, delivery id and raw body through
`baukit_core::webhook_signature`. Timestamp skew is at most 300 seconds,
inclusive. Normal event age is at most seven days. Replay relaxes age only;
it still checks source, subject, type, payload and future occurrence, and
forces reward mode `off`. `suite.connection.tested` has an empty payload,
bypasses subscriptions only for an active link, and updates `last_received_at` without
inbox or reward work.

Payload catalogs permit at most 32 keys matching `^[a-z][a-zA-Z0-9]{0,63}$`.
Unknown fields and null values fail. Optional values must be omitted.
Integers reject JSON floats, bounds are inclusive, identifiers use their declared
length and ASCII character rules, UUIDs are lowercase and hyphenated, dates are
canonical civil dates, and timestamps are RFC 3339. `totalXp` must use the JSON
safe integer maximum `9007199254740991`. Products retain their catalog; Baukit's
two-app catalog is only a test sample.

## Hosted authorize pages

Set a full consent URL per authorizing peer. This matches hubs whose route ends
in the authorizer's product ID, and lets each peer move to hosted consent separately:

```toml
[suite.peers.beta]
api_url = "https://beta.example/api/v1"
web_url = "https://beta.example"
authorize_url = "https://account.example/portal/suite/authorize/beta/"
```

The environment key is `<PREFIX>__SUITE__PEERS__BETA__AUTHORIZE_URL`.
`SuiteConfig::validate` rejects invalid URLs during config loading, including
inactive peers. `PeerRegistry::new` repeats the check for programmatic settings.
URLs must be absolute HTTPS, without credentials, query or fragment. HTTP is
allowed only for loopback hosts with `suite.allow_loopback = true`.
The configured path, including a trailing slash, stays intact. `start` appends
`client`, `state`, `code_challenge`, and optional `hint` and `hint_domain`.
Without the override it still returns `<peer web origin>/suite/authorize` with
the same query encoding and ordering.

For programmatic configuration, use
`PeerUrls::new(api_url, web_url).with_authorize_url(full_url)` inside
`PeerRegistrySettings::default().with_public_urls(api_url, web_url).with_peer(id, urls)`.
`with_allow_loopback(true)` enables local HTTP. `SuiteConfig`, `PeerUrls` and
`PeerRegistrySettings` are non-exhaustive; mutate defaults for individual fields.

Products retain their local authorize page and all preview, approve, deny and
callback endpoints. A hosted page calls the authorizer with a product token.
Allow its origin in the product's CORS policy and register its exact token
callback with the product's public OAuth client before switching the URL.
The hosted registry and product registry must agree on product IDs, API bases
and event directions. Callbacks and PKCE exchange still belong to the products.
A page that approves because the preview said `autoApprove`, without a click,
sends `automatic: true` to `POST /suite/authorizations`. The product then answers
409 `suite_link_account_mismatch` when the hint does not name the account of the
token, for example because another account signed in after the preview.

`@baukit/suite-client` exports `suiteAuthorizeUrl(peer, input, options)` and
`validateSuiteAuthorizePeer(peer, options)`. The peer uses `webUrl` and optional
`authorizeUrl`; input uses `client`, `state`, `codeChallenge`, optional `hint`
and `hintDomain`. Set `options.allowLoopback` only for local development.
Validate peer configuration when loading it. `suiteAuthorizeUrl` repeats the
validation and appends the same protocol parameters as Rust.

## Routes and failures

Mount the router under the product API base, usually `/api/v1`. Its paths are:

| Method and path | Success | Authentication |
| --- | --- | --- |
| `GET /suite/peers` | 200 | Principal |
| `GET /suite/links` | 200 | Principal |
| `POST /suite/links` | 201 | Principal |
| `POST /suite/links/requests/{id}/complete` | 201 | Principal |
| `GET /suite/links/callback` | 303 | Recorded state |
| `POST /suite/links/exchange` | 201 | Code and PKCE |
| `GET /suite/links/{id}` | 200 | Principal |
| `PATCH /suite/links/{id}` | 200 | Principal |
| `DELETE /suite/links/{id}` | 204 | Principal |
| `POST /suite/links/{id}/test` | 202 | Principal |
| `POST /suite/links/{id}/reenable` | 200 | Principal |
| `POST /suite/links/{id}/replay` | 202, empty body | Principal |
| `GET /suite/links/{id}/deliveries` | 200 | Principal |
| `POST /suite/links/{remoteLinkId}/revoke` | 204 | Signed request |
| `GET /suite/authorizations/preview` | 200 | Principal |
| `POST /suite/authorizations` | 200 | Principal |
| `POST /suite/authorizations/deny` | 200 | Principal |
| `POST /suite/inbound/{linkId}` | 202 new, 200 duplicate | Signed request |

The router mounts each path with the same parameter names as `SuiteOpenApi`, so
a route test can match a matched path against the OpenAPI document unchanged.

Principal middleware inserts `SuiteUser { id, suite_subject, display_name }` and runs the rest of
the request in `baukit_erasure::with_write_fence`. Without the fence the first write of a Principal
route answers 500. Do not wrap these routes in `with_system_writes`.
Exempt callback, exchange, inbound and revoke routes from bearer enforcement.
The principal extractor still protects the other routes. Peer responses contain
metadata and links, without product mapping metrics.

Errors use the Baukit error envelope. Protocol codes include `suite_disabled`
(403), `suite_peer_unknown` (400), `suite_return_url_invalid` (400),
`suite_code_invalid` (422, or 400 for an unknown callback state),
`suite_link_account_mismatch` (409), `suite_signature_invalid` (401),
`suite_payload_invalid` (422), `suite_event_id_conflict` (422),
`suite_link_revoked` (410), `suite_link_inactive` (409),
`suite_replay_window` (422), `suite_replay_throttled` (429),
`suite_quota_exceeded` (429, from an applier quota that resets),
`suite_peer_unreachable` (502) and `suite_unavailable` (503).
A route answers 403 `forbidden` when product code returns `SuiteStoreError::Refused`. The middleware
around the routes answers 503 `unavailable` when a service it needs is down, such as the rate limit store.
`SuiteErrorCode` holds both codes.
Envelope validation retains the `event_*` codes from `baukit-events`.
Every route that reads the database returns 503 `suite_unavailable` with `Retry-After: 5` and
`x-baukit-unavailable-scope: service` while the database is unreachable. A statement that the database
refuses is a fault of the service and returns 500. Product code behind the routes keeps this
distinction when it converts its `sqlx::Error` with `SuiteStoreError::from`.
An absent applier returns 503 with `Retry-After: 300` before persisting activity.
Other users' links and requests return 404 `not_found`.

Supply one `baukit_ratelimit::RateLimitStore` to the context. Redis
shares budgets across processes. Unknown sources fail before a database read
or limiter key. An unknown link ID and a wrong signature for a known link both
consume `suite:inbound:unknown:{source}`, 20 per 60 seconds, and get the same
answers, so an unsigned caller cannot tell whether a link exists or use up its
limit. Signed calls consume `suite:inbound:{link_id}`, 120 per 60 seconds.
The service charges both after it has read the link and checked the signature,
so mount the suite router inside the product's rate limiter. The template test
`every_route_is_limited_capped_and_hardened` checks that for each path of the
OpenAPI document, including the merged `SuiteOpenApi`. When no root key opens
the data key of a link, calls to every link sealed with that key answer 500,
and an unknown ID still answers 401. That is a fault of the deployment, and a
caller can then tell these links from unknown IDs.
Failed exchanges consume `suite:exchange:{client}`; valid exchanges and
authenticated retries remain usable when that bucket is exhausted.
Rate-limited responses include `Retry-After`.

Workers use queue `suite-events`, concurrency 4, ten attempts and backoff
starting at 30 seconds up to six hours. A 2xx succeeds; 401/403 marks
`needs_attention`; 410 revokes. Other nonretryable statuses reject the job.
408, 425, 429, 5xx and transport failures retry. Peer `Retry-After` is capped
at 300 seconds. Each failed attempt counts once when it finishes, and twenty
in a row disable delivery. A disabled link gets one probe delivery after an
hour, then after 2, 4, 8 and 16 hours and every 24 hours after that. A
delivered probe, or reenable, resets the count and the link is healthy again.
When the egress breaker for the peer is open, or its concurrency limit is
full, the job is deferred for the breaker's delay. Nothing reaches the peer
and the attempt does not count. Its outcome is `deferred`. A deferred probe of a
disabled link stays due, so the retried job is the probe.

Other jobs of a disabled link are deferred while a probe is on its way, and end as
`disabled` when it fails. A probe without a stored result after five minutes is
abandoned, for example because the worker stopped, and the next job of the link
probes again. Replay a healthy link to send the events that ended as `disabled`.

A product that must not send an event, for example because the account has not
consented, wraps the delivery runner and returns `DeliveryAction::Withheld`. The
job handler then calls `SuiteDeliveryRunner::withhold`, which finishes the job
with `last_error = 'suite_delivery_withheld'` on its `job_outbox` row and counts
the outcome `withheld`. The link stays active and healthy. The event is not
sent later on its own. Once the account consents, `replay` sends the events of
the replay window again. `SuiteLinkStore::find_link` gives the link's
owner, and `consent_permits` in `baukit-data-subject` reads the decision on the
product's connection.

The cleanup revokes a link that is older than 7 days and never delivered or
received an event, and enqueues `suite.links.revoke`, so the peer ends its side
too. It deletes a link 30 days after it was revoked. A withheld event sets `last_withheld_at` on the link, and the
cleanup keeps the link until 365 days after that time. `replay` goes back no
further, so a link whose newest withheld event is older has nothing left to send.

Metric names are fixed. The scrape labels (`service`, `environment`) name the product.

| Metric | Labels |
| --- | --- |
| `suite_events_ingested_total` | `outcome` |
| `suite_deliveries_total` | `outcome` |
| `suite_emission_skipped_total` | `reason` |

The cleanup runner counts failures in `suite_cleanup_failures_total`, without
labels.

## Adopt in a product

1. Embed the product's peers and catalog. Construct
   `PeerRegistry::new(own_app: &str, peers_json: &str, settings: PeerRegistrySettings)`
   and `PayloadCatalog::from_json(json: &str)`. App ids are validated strings,
   starting with a lowercase letter, then lowercase letters, digits or `_`,
   with at most 64 bytes. Both public URLs, both peer URLs and at least one
   event intersection are required for an active peer. No active peer means
   standalone mode: peers are hidden and emission enqueues nothing.
   `PeerRegistry::peer_metadata(&self, id: &str) -> Option<&PeerMetadata>` looks
   up the own app and inactive peers as well as active peers. Use its `scheme`
   for product action links, such as `<scheme>://action/start-today`.
   `metadata()` still returns the full embedded list.
2. Embed `SuiteConfig` as `suite` in the product settings and delegate its
   `Validate` implementation. Call `validate_for(own_app, peers_json, keys)`
   at startup. Active mode requires managed data keys. URLs require HTTPS;
   `allow_loopback` permits HTTP only for localhost, 127.0.0.1 or ::1.
3. For a product adding suite tables, copy the suite SQL files after the
   jobs migrations and `0001_baukit_data_keys.sql` of
   `baukit-credential-vault`. Constants are
   `baukit_suite::{SUITE_MIGRATION_SQL, SUITE_RUNTIME_MIGRATION_SQL, SUITE_LOCK_ORDER_MIGRATION_SQL, SUITE_RECORD_IDS_MIGRATION_SQL, SUITE_DELIVERY_PROBES_MIGRATION_SQL, SUITE_VALIDATE_LINK_CHECKS_MIGRATION_SQL, SUITE_DATA_KEYS_MIGRATION_SQL, SUITE_DATA_KEYS_VALIDATE_MIGRATION_SQL, SUITE_LINK_DATA_KEY_INDEX_MIGRATION_SQL, SUITE_REQUEST_VERIFIER_DATA_KEY_INDEX_MIGRATION_SQL, SUITE_REQUEST_SECRET_DATA_KEY_INDEX_MIGRATION_SQL, SUITE_LINK_WITHHELD_MIGRATION_SQL}`.
   Keep applied suite migrations in products that already have these tables.
   A product that copied the suite SQL under its own numbers keeps the files
   that correspond to `001_suite.sql` and `002_suite_runtime.sql`.
   Keep those product files and their SQLx migration history unchanged. Do not
   copy or run `001` and `002` again, and do not replace or renumber applied files.
   Add `003_suite_lock_order.sql` as a new product migration when upgrading
   from 0.10.2. Apply it before deploying the new store code. Add
   `005_suite_record_ids.sql` (`SUITE_RECORD_IDS_MIGRATION_SQL`) the same way when
   upgrading past 0.30.6. It replaces the
   failure trigger with job-only accounting records and preserves the counters
   already recorded. A product with its own numbered copies adds this migration
   after them. The crate exposes SQL constants; it does not run migrations.
   Compare their schema with the shipped SQL, keeping product owner foreign
   keys. Add a migration only for other differences.
   Owner ids are UUIDs; no owner foreign key is shipped. Add missing owner
   foreign keys with this product migration for each of `suite_links`,
   `suite_link_requests`, `suite_link_codes` and `suite_inbound_events`, replacing
   `owners` and the constraint name for each table:

   ```sql
   ALTER TABLE suite_links ADD CONSTRAINT suite_links_owner_fk FOREIGN KEY (user_id) REFERENCES owners(id) ON DELETE CASCADE;
   ```

4. Implement these product ports with plain `async fn` in the impl (no `async_trait`):

   ```rust,ignore
   async fn SuiteEventApplier::apply(
       &self, connection: &mut PgConnection, event: SuiteApplyEvent<'_>,
   ) -> Result<AppliedOutcome, SuiteStoreError>;

   async fn SuiteReplaySource::replay_since(
       &self, connection: &mut PgConnection, owner_id: Uuid, since: jiff::civil::Date,
   ) -> Result<Vec<SuiteEvent>, SuiteStoreError>;

   async fn SuiteIdentitySource::identity(
       &self, owner_id: Uuid,
   ) -> Result<SuiteIdentity, SuiteStoreError>;

   async fn SuiteIdentitySource::identity_in_transaction(
       &self, connection: &mut PgConnection, owner_id: Uuid,
   ) -> Result<SuiteIdentity, SuiteStoreError>;

   async fn SuiteErasureOwnerLookup::lock_owner_in_transaction(
       &self, connection: &mut PgConnection, owner: Uuid,
   ) -> Result<(), sqlx::Error>;
   ```

   Override the default `SuiteEventApplier::lock_owner(connection, owner)`
   hook when product writers lock the owner row, for example with
   `SELECT id FROM users WHERE id=$1 FOR NO KEY UPDATE`. Lock deleted and
   deactivated owners too and check that state in `apply`. A filter in
   `lock_owner` turns connection tests and duplicate redeliveries for those
   owners into a permanent 404 `suite_rejected`. Ingest calls this hook
   after the suite owner advisory lock and before it locks the link. `apply`
   receives the same transaction with its inbox row already inserted.
   Follow the [crate lock order](https://docs.rs/baukit-suite/latest/baukit_suite/#postgresql-lock-order). Do all reward,
   ledger, progress and downstream event writes on the provided connection.
   Any error rolls back those writes and the inbox. Replay cannot grant a
   reward or return a ledger entry. Use `ValidatedPayload::deserialize<T>()`
   with a product type that denies unknown fields. Its errors convert through
   `?` to `SuiteStoreError::PayloadInvalid`, which returns HTTP 422 with
   `suite_payload_invalid`. Peers do not retry that rejection. The public
   `domain::validation` module exposes field validators for typed parsers.
5. Construct `PostgresSuiteLinkStore::new(pool)` and
   `PostgresSuiteEventOutbox::new(pool, registry, catalog, identities, share_xp)`.
   Put those stores, a `ReqwestSuitePeerClient::from_config(&config)`, limiter,
   replay source and identities into `SuiteDependencies`. Construct
   `SuiteContext::new(registry, catalog, dependencies, SuiteServiceConfig)`.
   The service config carries the data keys, initial replay days
   and global XP switch. Build link, delivery and ingest services, then
   `SuiteModule`. Mount `PostgresSuite::router(api)` or
   `adapters::public_limit::limited_router(SuiteHttpState { api }, store, limit)` and
   merge `SuiteOpenApi` into the product's OpenAPI document.
6. Emit `SuiteEvent { event_type, natural_key, occurred_at, payload }` at the
   product's domain write points. Before locking or writing product rows, call
   `SuiteEventOutbox::lock_owner_in_transaction(&mut PgConnection, owner_id)`
   on the domain transaction. This serializes the write with ingest and erasure.
   Call
   `SuiteEventOutbox::enqueue_in_transaction(&mut PgConnection, owner_id, &[SuiteEvent])`
   before commit. One job is created per matching active link. Rollback removes
   every job. XP is included only when both global and per-link switches are
   on. Invalid product payloads are skipped and counted; persistence failures
   return errors to the domain caller. An enqueue without the owner lock returns
   `SuiteStoreError::Timeout` if another suite transaction holds it. That error
   leaves the transaction usable. The product can roll back an atomic write or
   commit a best-effort write and recover the event through replay.
7. Register `SuiteJobHandler::new(Arc<D>)`, for any `D: SuiteDeliveryRunner`, with the jobs
   runner. Configure the queue, concurrency and backoff above. Supervise
   `run_hourly_cleanup(service, watch::Receiver<bool>)` alongside it. Cleanup
   runs on UTC hour boundaries. It logs storage errors, increments
   `suite_cleanup_failures_total` and retries at the next boundary. A transaction
   advisory lock skips concurrent cleanup on other replicas.
   If the product also runs `PostgresJobStore::cleanup_terminal_jobs`, configure
   every store used for that cleanup with
   `retain_kinds(&SUITE_JOB_TYPES)`, using `baukit_suite::SUITE_JOB_TYPES`.
   This keeps succeeded, cancelled and failed suite jobs for the suite's
   30-day cleanup. It preserves the history used by link detail and resend
   screens. Keep
   `retain_failed_kinds(&[baukit_erasure::IDENTITY_DELETE_JOB_TYPE])` on the same
   store for identity deletion failures that need repair. For example:

   ```rust
   use baukit_suite::SUITE_JOB_TYPES;

   let jobs = PostgresJobStore::new(pool.clone())
       .retain_kinds(&SUITE_JOB_TYPES)
       .retain_failed_kinds(&[baukit_erasure::IDENTITY_DELETE_JOB_TYPE]);
   ```

8. Wrap the product erasure implementation with `PostgresSuiteErasure`, using
   a `SuiteErasureOwnerLookup` for subject-to-owner resolution. Construct
   `SuiteErasureNotificationService` with that adapter and the delivery service.
   Call `erase_with_suite` with the erasure service, notifier, subject,
   `principal.authenticated_at()`, idempotency key and product erasure adapter.
   It sends best-effort revokes before opening an erasure transaction, with
   a 500 ms bound per link. The erasure goes on when a revoke fails, and it
   deletes the link secret, so nothing can retry. That peer shows the link as
   active until its next event gets a 401 and sets `needs_attention`, or until its
   user disconnects. It covers active, attention,
   disabled, and revoked links with a pending revoke job. Suite jobs and rows
   are then deleted before product rows in the erasure transaction.
   `owner_in_transaction` reads without `FOR UPDATE`. The adapter takes the suite
   owner advisory lock, then calls `lock_owner_in_transaction(connection, owner)`.
   Implement that hook with `SELECT id FROM owners WHERE id=$1 FOR UPDATE`, using
   the product's owner table. The advisory lock waits for domain writes that use
   the outbox owner lock. The row lock also waits for inserts that reference the
   owner. Product erasure then deletes its rows. Preserve
   this lock order when adding owner foreign keys.
9. Add `@baukit/suite-client` to the client. Supply authenticated transport from
   `@baukit/api-runtime` with `sessionSubject`, a check for the signed-in account,
   persistent OAuth state, same-tab web redirects and native auth-session
   adapters. Use `SuiteSession.connect(peerApp)` and `handleRedirect(url)`;
   render `SuiteAuthorizeMachine`, `SuiteLinkedMachine` and `ConnectedApps`.
   A successful `ConnectedApps.connect(peerApp)` returns a ready state with
   `completed: { peerApp, requestId }` after refreshing its lists. Pass that
   request id to `SuiteNavigationStore.claimSuiteConnectionAnnouncement`.
   Share this store with `SuiteLinkedMachine` so the native auth session and
   redirect handler announce the connection once. A later `load()` clears
   `completed`. This additive state field keeps the list state and completion
   id together.
   React products use `createSuiteRuntime` and the hooks in
   `@baukit/suite-client/react` instead of wiring these classes. The
   [suite guide](../guide/suite-and-platform.md#the-client-side) has an example
   for web and one for Expo.
   Register `suiteMessages`; validate intents with
   `createSuiteNativeIntentValidator(scheme)` and use `openSuitePeer` for
   native-to-web fallback. Product UI supplies event labels and mapping controls.
   Take `scheme` and the native return origin (`${scheme}://suite`) from
   `appScheme()` in the template's `mobile/src/app-scheme.ts`, never from the
   product name. The `dev` build variant registers `<scheme>-dev`, so a fixed
   `<scheme>://suite/linked` return opens the plain app instead of the dev
   build. `baukit doctor` prints a warning note for such a literal. The
   backend accepts the `-dev` return, so `peers.json` keeps the plain scheme.
10. Run the shared fixture checks and product conformance tests. Copy protocol
    vectors only when the product needs a vendored copy. Check `sha256sum -c
    SHA256SUMS` from `fixtures/suite-events/v1`, and compare its protocol fixtures
    with Baukit before changing either side. The sample peers and catalog are
    neutral test data, not the product's deployment metadata.

### Native link query schemes

`@baukit/suite-client/peers` has no runtime dependencies and exports both ESM and
CommonJS. `parsePeersFile(json: unknown): PeerMetadata[]` accepts a parsed
schema-version-1 peers file. It checks the Rust registry's ids, schemes, required
fields, string lists and reward modes, and rejects unknown fields and duplicate
ids. `displayName` must be a string. `peerLinkQuerySchemes(peers, ownAppId)`
returns every other app's scheme, deduplicated and sorted. Products own their
`peers.json`; the package ships no deployment metadata.

A product can use these helpers in `plugins/with-suite-link-queries.cjs`:

```js
const { readFileSync } = require('node:fs');
const { withInfoPlist, withAndroidManifest } = require('@expo/config-plugins');
const { parsePeersFile, peerLinkQuerySchemes } = require('@baukit/suite-client/peers');

module.exports = (config, { ownAppId, peersPath }) => {
  const peers = parsePeersFile(JSON.parse(readFileSync(peersPath, 'utf8')));
  const schemes = peerLinkQuerySchemes(peers, ownAppId);
  config = withInfoPlist(config, (mod) => {
    const existing = mod.modResults.LSApplicationQueriesSchemes ?? [];
    mod.modResults.LSApplicationQueriesSchemes = [...new Set([...existing, ...schemes])].sort();
    return mod;
  });
  return withAndroidManifest(config, (mod) => {
    const queries = (mod.modResults.manifest.queries ??= []);
    const intents = queries.flatMap((query) => query.intent ?? []);
    const missing = schemes.filter((scheme) => !intents.some((intent) =>
      intent.action?.some((action) => action.$['android:name'] === 'android.intent.action.VIEW') &&
      intent.data?.some((data) => data.$['android:scheme'] === scheme)
    ));
    if (missing.length) queries.push({ intent: missing.map((scheme) => ({
      action: [{ $: { 'android:name': 'android.intent.action.VIEW' } }],
      data: [{ $: { 'android:scheme': scheme } }],
    })) });
    return mod;
  });
};
```

Register the plugin in `app.config.cjs` with the product's app id and an absolute
`peersPath`, such as `require.resolve('./suite/peers.json')`. It preserves existing
iOS queries and Android intents. Changing peers requires a new native build.

Configuration keys use the product prefix without renaming:

| `<PREFIX>__SUITE__...` | Default |
| --- | --- |
| `PUBLIC_API_URL`, `PUBLIC_WEB_URL` | unset |
| `PEERS__<APP>__API_URL`, `PEERS__<APP>__WEB_URL` | unset |
| `ALLOW_LOOPBACK` | false |
| `ALLOW_DEV_SCHEME` | false, set true only for dev builds |
| `INITIAL_REPLAY_DAYS` | 90, at most 365 |
| `SHARE_XP` | true |
| `IDENTITY_DOMAIN` | unset |
| `IDENTITY_CLAIM` | `suite_sub` |

Apply the ten steps above in every product. Confirm the current migration head
and emit points in each product before adoption.

Every product must add owner foreign keys, erasure inventory coverage, deployment
config, both suite pages, native intent routing where applicable, and its own
applier tests. Host `/suite/authorize` with `Content-Security-Policy:
frame-ancestors 'none'` and `Referrer-Policy: no-referrer`. The headless machine
also refuses framed pages, but the product owns these hosting headers.

## Error codes

`baukit_suite::SUITE_ERROR_CODES` and `@baukit/suite-client`'s readonly
`SUITE_ERROR_CODES` tuple list suite protocol errors, stored delivery failures,
and default HTTP error codes in sorted order. The client exports the
`SuiteErrorCode` union for product error mappings. Products can add their own
middleware errors.

Both lists match `fixtures/suite-events/v1/error-codes.json`. The test kit embeds
the same file. The suite OpenAPI error envelope uses this list as its `code` enum.
Failed authorization states preserve the server's JSON `details` object when
present. Use `suiteErrorDetails` alongside `suiteErrorCode` for other flows.
