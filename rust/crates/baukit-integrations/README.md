# baukit-integrations

`baukit-integrations` contains two small provider ports: paged imports and
credential probes. It carries no HTTP client, database, or provider adapter, so
depending on it does not pull in a driver you never call.

The crate is opt-in. It is not part of the generated backend template and is not
wired into `baukit_config::BaukitConfig`.

## The port

```rust
# use std::collections::BTreeMap;
# use baukit_integrations::{
#     ClaimedConnectorJob, ConnectorError, ConnectorPage, VerifiedWebhook,
#     WebhookVerificationError,
# };
pub trait IntegrationConnector: Send + Sync + 'static {
    type Record;

    fn provider_id(&self) -> &str;

    fn verify_webhook(
        &self,
        headers: &BTreeMap<String, String>,
        body: &[u8],
    ) -> Result<VerifiedWebhook, WebhookVerificationError>;

    fn requires_credentials(&self) -> bool { true }

    fn fetch_page<'a>(
        &'a self,
        job: &'a ClaimedConnectorJob,
        credentials: Option<&'a [u8]>,
    ) -> impl Future<Output = Result<ConnectorPage<Self::Record>, ConnectorError>> + Send + 'a;
}
```

`Record` is your normalized type. The contract never looks inside it, which is
the point: `ConnectorPage<T>` carries the batch and the cursor, and you keep
your own shape.

Implement `fetch_page` with `async fn`. Code that runs one connector takes it
as a generic. A registry that mixes connector types keyed by `provider_id` holds
`Arc<dyn DynIntegrationConnector<Record = MyRecord>>`; every connector
implements `DynIntegrationConnector` through a blanket impl.

## One retry vocabulary

`ConnectorError` carries a `RetryClass` re-exported from `baukit-http`. There is
no second retry enum to translate into. Whatever
`classify_http_status` decided at the response boundary is what the runner sees:

```rust
use baukit_http::classify_transport_error;
use baukit_integrations::{ConnectorError, RetryClass};

fn on_transport_failure(is_timeout: bool) -> ConnectorError {
    let class = classify_transport_error(is_timeout);
    ConnectorError::new(
        if is_timeout { "timeout" } else { "provider_unavailable" },
        class,
    )
}

assert_eq!(on_transport_failure(true).class, RetryClass::Timeout);
assert!(on_transport_failure(false).is_retryable());
assert!(!ConnectorError::revoked("token_revoked").is_retryable());
```

The `code` is stable, non-localized diagnostic text safe to persist and to show
an operator. Never put provider body text there; it may carry credentials.

## Composing with baukit-jobs

`baukit-integrations` does not depend on `baukit-jobs` and does not replace it.
The runner still owns leases, attempt caps, and backoff. Your handler is the
three lines between them: a job payload names the connection, you call
`fetch_page`, and the `RetryClass` decides requeue against terminal failure.

```rust
use baukit_integrations::{ConnectorError, ConnectorPage, RetryClass};
use baukit_jobs::JobError;

fn to_job_error(error: &ConnectorError) -> JobError {
    match error.retry_after() {
        Some(delay) => JobError::retryable_after(error.code, delay),
        None if error.is_retryable() => JobError::retryable(error.code),
        None => JobError::permanent(error.code),
    }
}

// A rate limit that named a delay honors it instead of the runner's backoff.
let limited = ConnectorError::new("rate_limited", RetryClass::RetryAfter(
    std::time::Duration::from_secs(30),
));
assert!(to_job_error(&limited).is_retryable());

// A revoked credential stops retrying; only the owner reconnecting fixes it.
assert!(!to_job_error(&ConnectorError::revoked("token_revoked")).is_retryable());

// A page that returns a cursor means the handler should enqueue the next window.
let page = ConnectorPage::with_cursor(vec!["record"], serde_json::json!({"after": "abc"}));
assert!(page.has_more());
```

Two rules the runner does not enforce for you. Requeue the next window only when
`ConnectorPage::has_more()` is true, otherwise the import never ends. And keep
`max_attempts` on the enqueued job, because `RetryClass::is_retryable` says the
call *can* succeed, not that it should be tried forever.

`JobError::retryable_after` overrides the runner's exponential delay but not the
persisted `max_attempts` cap. A provider that keeps asking for a 30 second wait
still lands in `failed` with `JobFailureReason::AttemptsExhausted`.

## Webhooks

`verify_webhook` does two jobs and the order matters. Check the signature before
parsing the body, so a caller reaching `WebhookVerificationError::InvalidEvent`
has already proven the sender holds the shared secret. That distinction is worth
a separate metric label; the two failures mean different things during an
incident.

What comes back is a `VerifiedWebhook`: the provider's `delivery_id`, a
`signature_digest` as a fallback dedupe key for providers that reuse or omit
delivery identifiers, the resolved `connection_id`, and the job to enqueue.

The connector computes the dedupe identity. It does not decide whether that
identity was already seen, because the answer lives in your delivery table.
`WebhookIngestResult::Accepted` or `Duplicate` is your store's verdict.

## Connection health

`ConnectionHealth::after_failure(class)` turns a retry class into what the owner
should be told:

```rust
use baukit_integrations::{ConnectionHealth, RetryClass};

assert_eq!(
    ConnectionHealth::after_failure(RetryClass::Unavailable),
    ConnectionHealth::Degraded,
);
assert!(ConnectionHealth::after_failure(RetryClass::Revoked).needs_owner_action());
```

`ConnectionStatus` accumulates that over attempts. Call `succeeded` to clear the
failure state and `failed` to record a code and the next retry time. It
serializes as snake case, so it can go straight into a status response.

## Credential probes

Credential checks are not import jobs. Implement `CredentialProbe` on the
product adapter that calls the provider account endpoint:

```rust
use baukit_integrations::{CredentialProbe, CredentialProbeResult};

struct ProductCredentialProbe;

impl CredentialProbe for ProductCredentialProbe {
    async fn probe<'a>(&'a self, credential: &'a [u8]) -> CredentialProbeResult {
        // Build provider headers, call the product endpoint, enforce the
        // response limit, parse the provider body, and return Baukit types.
        todo!()
    }
}
```

A successful check returns `CredentialProbeSuccess` with an
`ExternalAccountId`. Baukit does not parse that identifier. Its `Debug` output
is redacted, it has no `Display` implementation, and it is limited to 1,024
bytes. Call `as_str` only when passing it to product-owned persistence or an
account model.

Failures use `CredentialProbeError`: `Revoked`, `MissingScope`, `RateLimited`,
`Timeout`, `Unavailable`, or `InvalidData`. `health()` maps them to the existing
connection health states. A valid `Retry-After` value stays on `RateLimited`.
Use `baukit_http::retry_after_from_headers` to parse delta seconds and HTTP
dates without copying header logic.

Set a finite client timeout and stop response reads at
`MAX_CREDENTIAL_PROBE_RESPONSE_BYTES`. Reject a larger response as
`InvalidData`, even if its prefix contains valid JSON. Discard provider response
text after classification. `CredentialProbeError` contains no dynamic string,
so public errors and outcome logs cannot accidentally include a token or
provider body.

## OAuth state for provider linking

A callback that trusts a signed `state` carrying the user id is open to login
CSRF. An attacker starts a flow, sends the authorize URL to a victim, and the
victim's provider account ends up linked to the attacker's user. The
`oauth-state` feature closes that. `state` is 256 random bits and the server
keeps only its hash. A `__Host-baukit-oauth` cookie binds the flow to the
browser that started it, and `complete` consumes the record once, within 10
minutes. With PKCE, an intercepted code is useless without the verifier.

Enable `features = ["postgres", "axum"]`, copy `OAUTH_STATE_MIGRATION_SQL` into
your migrations and run `purge_expired` from a daily job. The start route
belongs to an authenticated user. The callback carries no bearer, so put it
inside the rate limiter like every other route.

```rust,no_run
use baukit_integrations::oauth_state::{
    OAuthState, OAuthStateService, Pkce, StartOAuthFlow,
    axum::{binding_clear_cookie, binding_from_headers, binding_set_cookie},
    postgres::PostgresOAuthStateStore,
};
# use std::sync::Arc;
# use axum::http::HeaderMap;
# use sqlx::PgPool;
# struct CallbackQuery { state: String }
# fn provider_authorize_url(_state: &str, _challenge: Option<&str>) -> String { String::new() }
# async fn example(
#     pool: PgPool,
#     user_id: &str,
#     provider: String,
#     redirect: String,
#     query: CallbackQuery,
#     headers: HeaderMap,
# ) -> Result<(), Box<dyn std::error::Error>> {

let states = OAuthStateService::new(Arc::new(PostgresOAuthStateStore::new(pool)));

// GET /me/integrations/{provider}/start
let started = states
    .start(StartOAuthFlow { user: user_id.to_string(), provider, redirect, pkce: Pkce::S256 })
    .await?;
let url = provider_authorize_url(started.state.expose(), started.pkce_challenge.as_deref());
let cookie = binding_set_cookie(&started.binding, started.max_age)?;
// respond 303 to `url` with `Set-Cookie: cookie`

// GET /integrations/{provider}/callback?code=..&state=..
let state = OAuthState::parse(&query.state)?;
let binding = binding_from_headers(&headers)?;
let flow = states.complete(&state, &binding).await?;
// check flow.provider matches the path, exchange `code` with
// flow.pkce_verifier, link the account to flow.user,
// respond with `Set-Cookie: binding_clear_cookie()`
# let _ = (url, cookie, flow, binding_clear_cookie());
# Ok(())
# }
```

Map the errors to one response. `Unknown`, `Expired`, `AlreadyUsed` and
`BrowserMismatch` are separate variants for logs and metrics. Do not tell the
browser which one fired. A browser holds one binding cookie, so starting a
second flow in another tab makes the first one fail with `BrowserMismatch`.

To move a product to this, drop the signed user-carrying `state`, take the
user from `complete`, and add a callback test where a second browser's
cookie is denied.

## Renew access tokens

Many providers accept a refresh token once. If two jobs send the same one, or
an answer arrives and nobody stores it, the owner has to connect again.
`TokenRenewals` runs one renewal per connection at a time over all instances,
in a task that a dropped job does not end. It repeats the database write but
never the request. The write goes through
`VersionedCredentialVault::replace_version`, so it replaces only the tokens it
read, and a removed connection stays removed.

Enable `features = ["postgres", "token-renewal"]` and copy
`TOKEN_RENEWALS_MIGRATION_SQL` into your migrations, with the foreign key to
your owner table that its docs show. Store the tokens of a new connection with
`ProviderTokens::into_secrets`, which writes the field names that a renewal
reads.

```rust,no_run
use std::time::Duration;

use baukit_credential_vault::VersionedCredentialVault;
use baukit_integrations::token_renewal::{
    ACCESS_TOKEN, ProviderTokens, RenewalError, RenewalFailure, TokenProvider, TokenRenewals,
    postgres::PostgresRenewalStore, read_token_answer,
};
# use sqlx::PgPool;
# use uuid::Uuid;
# struct Answer { status: u16, retry_after: Option<Duration>, body: Vec<u8> }
# enum SendError { NotSent, NoAnswer }
# async fn post_refresh_token(_token: &str) -> Result<Answer, SendError> { Err(SendError::NotSent) }
# async fn call_provider(_token: Option<&[u8]>) -> u16 { 200 }

struct ExampleProvider;

impl TokenProvider for ExampleProvider {
    async fn renew(&self, refresh_token: &str) -> Result<ProviderTokens, RenewalFailure> {
        // One POST to the token endpoint through your `baukit-egress` client.
        match post_refresh_token(refresh_token).await {
            Ok(answer) => read_token_answer(answer.status, answer.retry_after, &answer.body),
            Err(SendError::NotSent) => Err(RenewalFailure::TryLater { retry_after: None }),
            Err(SendError::NoAnswer) => Err(RenewalFailure::AnswerLost),
        }
    }
}

# async fn example<V: VersionedCredentialVault>(
#     vault: V,
#     pool: PgPool,
#     owner_id: Uuid,
#     scope_id: Uuid,
# ) -> Result<(), RenewalError> {
let renewals = TokenRenewals::new(vault, PostgresRenewalStore::new(pool), ExampleProvider);

// In a job, before the call to the provider.
let mut secrets = renewals.current(owner_id, scope_id).await?;
if call_provider(secrets.get(ACCESS_TOKEN)).await == 401 {
    secrets = renewals.renew_refused(owner_id, scope_id, &secrets).await?;
    call_provider(secrets.get(ACCESS_TOKEN)).await;
}

// When the owner disconnects.
renewals.disconnect(owner_id, scope_id).await?;

// At shutdown, after the job runner stopped and before the pool closes.
renewals.pending().stored().await;
# Ok(())
# }
```

| What happened | The owner sees | The next renewal |
|---|---|---|
| `invalid_grant` | connect again | none, until the owner connects again |
| 429, 5xx, a request that did not go out | nothing | the same refresh token after the pause or `Retry-After` |
| no answer, a killed process, a 200 without an access token | nothing at first | the same refresh token after the pause. If the provider had used it, it answers `invalid_grant` |
| `invalid_client` and other refusals of the request | nothing | the same refresh token after the pause, once the operator repaired the setup |

The pause starts at 30 seconds and doubles up to an hour. It is stored before
the request, so it also holds after a restart. `RenewalError::class()` and
`health()` give the retry class and the connection health.

`current` renews 5 minutes before the access token ends, or in the last quarter
of its life when that is shorter. Without `expires_in` it never renews, and only
`renew_refused` does, after a 401.

A renewal can take 3 minutes while the database is away. Give `stored()` the
time that your shutdown has left. What does not finish counts as a lost answer.

`integration_token_renewals_total{outcome}` counts the requests. Watch
`unreadable`, `misconfigured` and `not_stored`: the owner does not see these.
[`models/ProviderGrant`](../../../models/ProviderGrant/README.md) is the model of
the protocol.

## What stays in your product

Per-provider persistence, the first token exchange, the provider-specific
token, request and error types, endpoints, headers, required scopes, response
parsing, account models, cursor formats, and dedupe heuristics. Deciding that
two providers reported the same measurement is a judgement about your data.

The reasoning is in
[ADR 0002](../../../docs/adr/0002-integration-connector-contract.md).

## Testing

`baukit_test::FakeConnector` scripts the six scenarios worth testing: healthy,
rate limited, unavailable, timeout, revoked, and exhausted. The four transient
ones fail once and then succeed, so a test can prove a handler actually retries;
`Exhausted` fails forever, which is how you reach the attempt cap on purpose.

```rust
use baukit_test::{FakeConnector, FakeConnectorScenario};
# use baukit_integrations::{ClaimedConnectorJob, IntegrationConnector};
# async fn example(job: ClaimedConnectorJob) {

let connector = FakeConnector::new("strava", FakeConnectorScenario::RateLimited);
assert!(connector.fetch_page(&job, None).await.is_err()); // first attempt
assert!(connector.fetch_page(&job, None).await.is_ok());  // retry succeeds
# }
```

For credential adapters, use
`baukit_test::check_credential_probe_conformance`. It starts a scripted loopback
HTTP server and runs healthy, revoked, missing-scope, rate-limit, timeout,
unavailable, malformed-data, and oversized-body cases. The product supplies the
raw responses, which keeps its scope headers and JSON shape out of Baukit.

## Migration

This release does not change `IntegrationConnector`, `ConnectorError`, or the
existing health types. Existing import adapters continue to compile. A product
with a local token-check trait can implement `CredentialProbe`, replace its
account string with `ExternalAccountId` at the boundary, and translate its six
local failures one at a time. Keep product error codes and connection-status
models by mapping `CredentialProbeError::code()` and `health()` in the service
layer.
