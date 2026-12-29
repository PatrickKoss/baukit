# Platform receiver

This product was generated with `baukit new --backend --platform`.
`capabilities.platform = true` records the capability in `baukit.toml`.
`[platform].migration` records its product-owned SQL migration for doctor.
Those are generation settings. Deployment-specific values belong in backend
runtime configuration and secret storage, so each deployment can choose its hub.

## Runtime configuration

For local development, run `make setup`, `make db-up` and `make migrate` before
`make run`. The root `.env.example` has the local PostgreSQL URL for the login
`{{ context.app_crate }}_app` and standalone
settings. No hub is required.

The backend embeds `PlatformConfig` as `ProductConfig.platform` and the ticket
source settings as `ProductConfig.platform_hub`. All environment keys start with
`{{ context.app_env }}__`. See the generated root `.env.example`.

| Suffix | Meaning |
| --- | --- |
| `PLATFORM__HUB_ISSUER` | Exact ticket issuer. Omit for standalone mode. |
| `PLATFORM__JWKS_URL` | Trusted public-key endpoint. Required in hub mode. |
| `PLATFORM__PRODUCT_ID` | Hub product audience, usually `{{ context.app_crate }}`. |
| `PLATFORM__SOURCE_APP` | Expected envelope source and signature source header. |
| `PLATFORM__EVENT_TYPE_PREFIX` | Optional distinct event prefix. |
| `PLATFORM__RECEIVER_SECRET` | Current HMAC secret. |
| `PLATFORM__PREVIOUS_RECEIVER_SECRET` | Previous secret during a rotation, otherwise the same value as the current one. |
| `PLATFORM__STANDALONE_DEFAULT__TIER` | Standalone tier, initially `free`. |
| `PLATFORM__STANDALONE_DEFAULT__FEATURES` | JSON array of standalone feature keys, initially `[]`. |
| `PLATFORM_HUB__TICKET_URL` | Full hub ticket endpoint URL. |
| `PLATFORM_HUB__SERVICE_TOKEN` | Server-side bearer token with entitlement-read scope. |
{% if context.auth_enabled %}| `PLATFORM_HUB__API_URL` | Hub API base URL. Turns on organization membership reads from `<api_url>/platform/v1/accounts/{suiteSubject}/organizations`. Optional. |
| `PLATFORM_HUB__IDENTITY_DOMAIN` | The hub's identity domain. The caller's suite subject is `<identity_domain>\|<sub>`. Set it exactly when `API_URL` is set. |
{% endif %}{% if not context.auth_enabled %}| `PLATFORM_HUB__API_URL` | Hub API base URL. Erasure reports go to `<api_url>/platform/v1/erasures/{erasureId}/receipts`. Required in hub mode. |
{% endif %}| `PLATFORM_HUB__ALLOW_LOCAL_HTTP` | Allow loopback HTTP for tests and local development, initially `false`. |

With no hub settings, `platform::compose` exposes an `Entitlements` service that
returns the standalone defaults. It mounts no inbound route. PostgreSQL still
stores product data. Partial hub configuration fails validation.
In hub mode, the API merges `POST /platform/inbound` outside user authentication.
HMAC authenticates the raw bytes. The OpenAPI spec includes the route in both
modes. `Extension<Entitlements>` is available to product HTTP handlers. Read with
`entitlements.current(subject, jiff::Timestamp::now().as_second()).await?`,
`has_entitlement(subject, feature, now)` or `has_tier(subject, tier, now)`.
Product code defines feature and tier meanings.

When the hub cannot answer and no fresh row is cached, `current` returns
`EntitlementError::Unavailable { retry_after }`. Let `?` convert it into
`ApiError`, which answers 503 with `Retry-After`, so clients back off instead of
reading a 500 as a broken product. `HubTicketSource` maps an open egress circuit
(`EgressError::CircuitOpen`) and a full bulkhead (`EgressError::Saturated`) to
`EntitlementSourceError::CoolingDown { retry_after }`, so the cache waits for the
breaker instead of counting the refusal as a hub failure.

The API adapter `HubTicketSource` POSTs `{suiteSubject, productId}` to the configured
ticket URL with the service token, then verifies the returned `{ticket}` using
hub JWKS. It binds issuer, audience and subject before caching. It allows public
HTTPS by default, rejects redirects and limits responses to 64 KiB. Adapt its
address policy for an explicitly allowed private hub. The token is an injected
credential. Rotate it before expiry, or replace the source through
`platform::compose_with(pool, config, {% if context.auth_enabled %}erasures, {% endif %}source, events)` with an adapter that
refreshes client-credentials tokens, such as one built on
`baukit_suite::platform::HubClient`. Never put this token in a browser or app.

`HubClient` sends a hub `sbsvc_` service token from `platform_client.token`
(`{{ context.app_env }}__PLATFORM_CLIENT__TOKEN`) as the bearer, with no refresh
and no retry after a 401. In client-credentials mode it caches its token and
refreshes it before expiry or once after a 401. Configure one mode, not both. `PlatformConfig::credits` returns `ZeroCostCredits` in
standalone mode and `HubCredits` in hub mode for metered actions, and
`HubOrganizations` reads organization summaries after `organization.updated`.

Run migrations before starting the API. On cache miss or expiry, reads pull
current state. Entitlement notifications also pull before their receipt
transaction and store the snapshot in that transaction. Read failures return
errors instead of expired paid grants. Refresh active subjects daily and pull
current state when enabling a receiver, because the hub does not backfill.

## Product handler

Implement the product's `PlatformEvents` port in the ports crate, and pass it to
`platform::compose_with`. The default `LoggingPlatformEvents` logs event types.
{% if context.auth_enabled %}It returns a retryable error for erasure requests until the product implements
its erasure policy.{% else %}Erasure requests never reach it: `ProductPlatformHandler` handles them, as the
next section describes.{% endif %} Entitlement events use `EntitlementEventHandler`; other
known events reach the product handler with `EventContext`. Use
`context.postgres()` for writes that must commit with the receipt.{% if context.auth_enabled %}
Write rows about people, such as seat holders, through `EventWriteGuard`. It skips a
person who erased the account.{% else %}
Write rows about people as [Erasure and late events](#erasure-and-late-events) shows.{% endif %}

Return `PlatformError::Unavailable` for a retry and `Invalid` for permanent rejection.

{% if context.auth_enabled %}## Organization membership

`GET /organizations/{organizationId}/membership` returns the caller's role. With
`PLATFORM_HUB__API_URL` set, `organization_plan` in
`backend/crates/{{ context.app_name }}-api/src/organizations.rs` builds a `HubAccountPlan` that reads
memberships from the hub and caches each one in this replica for at most
`ORGANIZATION_CACHE_TTL_SECONDS`. `platform::compose_with` wraps the event handler in
`MembershipEvictionHandler`, so a membership, seat or organization event evicts the
cached role on the replica that received it. The other replicas keep it until the TTL ends.

The route answers 403 when the hub does not list the caller, when the role is below
member, and always when no hub API URL is set. It builds the suite subject from the
token's `sub` claim. If your identity provider keeps the suite ID in another claim,
change `SUBJECT_CLAIM` and the claims passed to `suite_subject`.

Gate your own organization routes with `require_role` on the same plan. Merge them into
`PlatformServices.organization_routes`, so they get authentication, rate limits and the
erasure fence.
{% else %}When the product adds a `HubAccountPlan` with organizations, wrap its handler in
`MembershipEvictionHandler::new(plan.clone(), handler)` so membership, seat and
organization events evict cached roles on this replica. Gate organization
routes with `require_role`.
{% endif %}A `StandaloneAccountPlan` needs an `OrganizationMembership` adapter over the
product's member table, or `NoOrganizationMembers`.

## Erasure and late events

{% if context.auth_enabled %}The generated `PostgresProfileErasure` calls
`PostgresEntitlementCache::forget_in_transaction(subject, connection)` in the
same transaction as profile deletion. The generated test covers commit and
rollback. Hub erasure handling must call the product erasure service and report
completion to the hub after product erasure finishes.

An entitlement row is keyed by the suite subject, `<identity_domain>|<sub>`. In hub mode
`PostgresProfileErasure::with_identity_domain` receives `PLATFORM_HUB__IDENTITY_DOMAIN`, deletes
the rows of that subject and returns it from `further_subjects`, so the erasure fences it too.
If your identity provider keeps the suite ID in another claim, return the suite subject that
your own mapping gives.
{% else %}This flavor has no account of its own, so the hub erasure request is the
erasure path. On `account.erasure_requested`, `ProductPlatformHandler` calls
`PostgresEntitlementCache::forget_in_transaction(subject, connection)` on
`context.postgres()` and inserts the `erasureId` with a SHA-256 digest of the
subject into `platform_erasures`. Both writes commit with the receipt, so a
failed delivery rolls back and the hub retries it.

`ErasedSubjectFilter` wraps the receiver's handler. For `entitlements.changed`
it checks the digest before `EntitlementEventHandler::prepare_at` pulls a ticket,
and again in the receipt transaction. An erased subject's event is acknowledged
without a pull, so a late event cannot store the row again. The check in the receipt
transaction and the erasure take the same lock per person, so neither misses the other
when they run at once.

Read-through calls bypass the receiver. Call `PostgresPlatformErasures::is_erased(subject)`
before `entitlements.current(subject, now)`, and `forget_if_erased(subject)` after it. The
second call deletes what the read stored when an erasure ran beside it. Drop the answer
when it returns `true`.

`ErasedSubjectFilter` passes every other event on without a check. A `PlatformEvents`
handler that stores rows about people, such as seat holders, first calls
`lock_and_find_erased(connection, &people)` from the postgres crate on
`context.postgres()`. Name everyone of the event in one call and before any other lock.
Skip the people it returns and write the others. Delete those rows in `erase_subject` in
`backend/crates/{{ context.app_name }}-postgres/src/platform.rs`.

In hub mode the API process runs `platform::spawn_erasure_reports`. Every
60 seconds it calls `deliver_erasure_receipt` with `ErasureReport::Completed` for each pending
erasure, oldest first. That sends
`POST <api_url>/platform/v1/erasures/{erasureId}/receipts` with `{"state": "completed"}` and the service
token. The row is marked reported after
a 2xx answer, or a 409 with `erasure_finalized` or `erasure_receipt_conflict`: the hub then has the
result already. A failed report stays pending for the next run. Replicas can report
the same erasure twice, and the hub treats a repeat as one report. The Baukit
guide `docs/platform/platform-receiver.md` has the full hub contract. Reported rows are deleted 30 days later. The
fence then lapses, which matches the receipt replay window.
The loop runs under `baukit_runtime::supervised_loop` and sets
`background_loop_last_success_timestamp_seconds{loop="platform_erasure_reports"}`
after each successful run. Alert when it falls behind.
{% endif %}{% if context.auth_enabled %}
`platform::compose` passes the erasure store to
`PostgresEntitlementCache::new`. The cache then creates no row for a
subject that was ever erased when `entitlements.changed` arrives. The event counts as
handled, so the hub does not send it again. After a new onboarding, the first call of
`Entitlements::current` creates the row, and later events update it. A read inside a request with
the write fence creates no row once that profile is erased.

Code that reads only the cache misses an event that arrives between the new onboarding and that
first call. It sees no row until something calls `Entitlements::current` for the user. Call it
after sign-in, or read through it instead of the cache.
{% endif %}
## Receipt retention

The daily maintenance run deletes receipts 30 days after they arrived. Its list of
purges is in the binary crate's `maintenance` module.

{% if context.worker %}`WorkerJobHandler` runs it as the job `retention.purge`. At startup, every replica
enqueues the slot of the current UTC day, whose idempotency key makes replicas and
restarts share one job. A failed purge makes the job retry. Monitor failed
`retention.purge` jobs and retry them through the job operations API after fixing the
failure. The worker must be running for retention to advance.
{% else %}This flavor has no durable worker. The chart's `maintenance` CronJob runs the `purge`
binary of the API image. To run it by hand, with the same runtime database settings:

```sh
cargo run --manifest-path backend/Cargo.toml -p {{ context.app_name }}-bin --bin purge
```

It prints one line per table and fails when a purge failed.
{% endif %}
For a longer replay window, replace the entry with `without("platform_inbound_receipts")`
and `with`, and call `PostgresPlatformInbox::purge_received_before` in it;
never lower it below 30 days.
Pruning receipts permits replay, so external effects must tolerate it.

## Deploy and client checks

Generated Helm values use the chart's `platform.receiverSecretRef` keys `name`,
`key` and `previousKey`. The generated defaults leave `name` empty, so a
standalone deployment needs no receiver Secret. The commented hub example in
`deploy/values.yaml` supplies the issuer, JWKS URL, product, source and ticket URL
through `config.overrides`. In hub mode, create the receiver Secret through the
secret manager with both keys, `current` and `previous`, and give them the same
value. To rotate, write the new value to `current` and leave the old one in
`previous`. The API reads the changed files without a restart. Then make the hub
sign with the new value, and at the end set `previous` to the new value too. A
key that is missing when the API starts has no effect until a restart. Put
`PLATFORM_HUB__SERVICE_TOKEN` in the product runtime Secret. Migration and worker
commands load the same runtime configuration. The hub example gives them an
explicit reference to the current receiver secret so validation also succeeds
in those processes. Allow network egress to the hub and expose `/platform/inbound`
through the API ingress.

Web and mobile templates have no entitlement-check location. When adding one,
install `@baukit/suite-client` and use its offline verifier with trusted public
keys. Fetch and refresh those public keys separately:

```ts
import { verifyTicket } from '@baukit/suite-client/entitlements';

const claims = verifyTicket(ticket, trustedJwks, {
  issuer: configuredHubIssuer,
  audience: productId,
  now: Math.floor(Date.now() / 1000),
});
if (claims.sub !== currentSuiteSubject) throw new Error('ticket subject mismatch');
```
