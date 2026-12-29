# Connect a third-party provider

At the end of this page your backend imports records from a provider through a connector, accepts the provider's signed webhooks, links a user's provider account through an OAuth flow bound to their browser, and keeps the provider tokens encrypted at rest. The page is for product developers adding a provider integration. No template wires integrations, so you build each piece in your own backend from `baukit-integrations`, `baukit-credential-vault`, `baukit-jobs` and `baukit-test`.

The running example is a fictional provider with the id `example`. It has an OAuth authorize endpoint, a paged records API and HMAC-signed webhooks.

## What baukit gives you and what you write

Baukit ships the ports and the parts that are easy to get wrong:

- `IntegrationConnector`, the port your provider adapter implements, in `baukit-integrations`.
- `ConnectorError` with the shared `RetryClass` from `baukit-http`.
- `ConnectionHealth` and `ConnectionStatus` for what the owner sees.
- `CredentialProbe` for checking a stored credential.
- `TokenRenewals` behind the `token-renewal` feature, which renews access tokens without losing a connection.
- `OAuthStateService` behind the `oauth-state` feature, with PostgreSQL and axum adapters.
- `CredentialCipher` and the `CredentialVault` port in `baukit-credential-vault`.
- `FakeConnector`, `check_credential_probe_conformance` and `check_postgres_inbox_conformance` in `baukit-test`.

Your product keeps the rest. That is the first token exchange, the request to the token endpoint, provider request and response types, endpoints, scopes, cursor formats, account models, the vault table and the webhook delivery table. The split is recorded in [ADR 0002](../adr/0002-integration-connector-contract.md).

Add the crates to the adapter crate of your backend:

```toml
baukit-integrations = { version = "...", features = ["postgres", "axum", "token-renewal"] }
baukit-credential-vault = "..."
```

The `postgres` feature turns on `oauth-state`. Use the version your other baukit crates pin.

## Step 1: store credentials in the vault

Do this first, because every later step reads a token. `CredentialVaultConfig` reads a keyring of `version:base64key` entries. The highest version is the write key. An empty keyring disables the vault and `cipher()` returns `None`.

Nest the config in your product settings. This snippet is a doctest in `rust/crates/baukit-credential-vault/README.md`:

```rust
use baukit_config::{Validate, ValidationErrors};
use baukit_credential_vault::CredentialVaultConfig;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct ProductConfig {
    credential_vault: CredentialVaultConfig,
}

impl Validate for ProductConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        self.credential_vault.validate()
    }
}
```

Generate a key with `openssl rand -base64 32` and set it through your app prefix, for example `ORDERS__CREDENTIAL_VAULT__KEYRING=1:<key>`. A malformed ring fails validation at startup.

Then implement `CredentialVault` over your own table. `store`, `load` and `delete` take `owner_id`. Put it into the WHERE clause of each statement, and return `NotFound` for a scope of another owner, the same as for a missing one. Generate the scope ID on the server and never take it from a request: `store` accepts an unused ID and refuses one that another owner holds, so a caller could tell the two apart. A job that loads a token needs the owner in its payload. Seal with `seal_record_for` and open with `open_record_for`. The access token and the refresh token then always open together, and only for the owner they were sealed for, so a change of the owner column in the database does not hand them to someone else. Store the returned `record_id` next to the fields. The crate README has the port skeleton and the rotation steps. With the `managed-keys` feature the keys live in PostgreSQL and rotate without a deploy, and `PostgresCredentialVault` is a ready `CredentialVault` on top of them. A generated product with sign-in already has the root key and the loops in `data_keys.rs`, so use that instead of a keyring. See [Managed keys](../../rust/crates/baukit-credential-vault/README.md#managed-keys). Never derive `Debug` on a type that holds a decrypted field. `CredentialSecrets` implements neither `Debug` nor `Display`.

## Step 2: link the account with OAuth state

The user clicks "Connect" in your app. Your backend redirects them to the provider, and the provider calls you back with a `code` and the `state` you sent.

A `state` that carries the signed user id is open to login CSRF. An attacker starts a flow, sends the authorize URL to a victim, and the victim's provider account gets linked to the attacker's user. `OAuthStateService` closes that hole by tying the flow to the browser that started it.

Here is what the code does, checked against `rust/crates/baukit-integrations/src/oauth_state/`:

1. `start(StartOAuthFlow { user, provider, redirect, pkce })` creates three random 256-bit tokens. They are the `state`, a `BrowserBinding` and, with `Pkce::S256`, a PKCE verifier.
2. The store keeps the SHA-256 hash of the state and of the binding, never the raw values. The user id, provider, redirect and verifier sit in the same row. The row expires after `DEFAULT_OAUTH_STATE_TTL`, which is 600 seconds. `with_ttl` changes it. The row can outlive an erased account until then, see [Tables that need a foreign key](privacy.md#tables-that-need-a-foreign-key).
3. Your start route sends the binding to the browser in the `__Host-baukit-oauth` cookie. `binding_set_cookie` builds it with `Max-Age` set to the TTL, `Path=/`, `Secure`, `HttpOnly` and `SameSite=Lax`. Lax is required because the provider's redirect back to you is a top-level cross-site navigation.
4. On the callback, `binding_from_headers` reads the cookie and `complete(&state, &binding)` deletes the row by state hash. The PostgreSQL store does that delete and writes a used marker in one statement, so exactly one concurrent callback wins.
5. Only after the delete does `complete` check expiry and then compare the binding hash in constant time. A wrong cookie returns `BrowserMismatch` and the state is gone. A retry with the right cookie then gets `AlreadyUsed`.

So the binding is a per-flow random cookie. It is not tied to your session cookie or to the logged-in user on the callback. The callback route carries no bearer, and `complete` returns the user who started the flow. Take the user from that result and never from the query string.

The test `another_browser_is_rejected_and_burns_the_state` in `rust/crates/baukit-integrations/src/oauth_state/tests.rs` shows the attack and the burn:

```rust
let attacker = service.start(input(Pkce::S256)).await.expect("start");
let victim = service.start(input(Pkce::S256)).await.expect("start");
let error = service
    .complete(&attacker.state, &victim.binding)
    .await
    .expect_err("mismatch");
assert!(matches!(error, OAuthStateError::BrowserMismatch));
let retry = service
    .complete(&attacker.state, &attacker.binding)
    .await
    .expect_err("burned");
assert!(matches!(retry, OAuthStateError::AlreadyUsed));
```

Wire it into your backend like this:

- Copy `OAUTH_STATE_MIGRATION_SQL` from `baukit_integrations::oauth_state::postgres` into a product migration. It creates `oauth_states` and `oauth_states_used`.
- Build `OAuthStateService::new(Arc::new(PostgresOAuthStateStore::new(pool)))`.
- Mount the start route behind your authentication, for example `GET /me/integrations/{provider}/start`. Respond 303 to the provider authorize URL with `started.state.expose()` and `started.pkce_challenge` in it, and set the cookie.
- Mount the callback outside authentication and inside the rate limiter. Parse the state with `OAuthState::parse`, call `complete`, check that `flow.provider` matches the path, exchange the code with `flow.pkce_verifier`, store the tokens through your vault, and clear the cookie with `binding_clear_cookie()`.
- Merge `baukit_integrations::oauth_state::postgres::purges(pool)` into the [maintenance run](jobs.md#one-run-for-every-purge).
- Map every `OAuthStateError` on the callback to one response. Log the variant, but do not tell the browser which one fired.

A browser holds one binding cookie. A second flow started in another tab replaces it, so the first tab's callback fails with `BrowserMismatch`.

The route wiring has no tested snippet. The crate README shows it as an untested `rust,ignore` block.

On the client, `@baukit/integrations-client` drives the redirect. `OAuthSessionCoordinator` saves a nonce before it opens the authorize URL and validates the return URL against `createReturnUrlValidator({ origin, paths })`. It returns `success`, `cancelled`, `timed_out`, `invalid_return` or `storage_mismatch`. That nonce check is a client-side guard. The server-side cookie check above is what stops login CSRF.

## Step 3: implement the connector

`IntegrationConnector` has an associated `Record` type, which is your normalized record. Implement `provider_id`, `verify_webhook` and `fetch_page`. `fetch_page` takes the claimed job and the decrypted credentials, and returns a `ConnectorPage<Record>` with the batch and an optional cursor. Override `requires_credentials` to return `false` for a provider that needs no token.

Implement `fetch_page` with `async fn`. A registry keyed by provider id that mixes connector types holds `Arc<dyn DynIntegrationConnector<Record = MyRecord>>`, which every connector implements.

Translate every provider failure into a `ConnectorError` with a `RetryClass`. Use `baukit_http::classify_http_status` for responses and `classify_transport_error` for transport errors. This is a doctest in `rust/crates/baukit-integrations/README.md`:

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

The `code` is a stable diagnostic string. Never copy provider body text into it, because it may hold a credential. Send outbound calls through `baukit-egress`, not a raw `reqwest::Client`. See [outbound calls and limits](outbound-and-limits.md).

## Step 4: run imports as durable jobs

`baukit-integrations` does not depend on `baukit-jobs`. The job runner owns leases, attempt caps and backoff. Your job handler loads the connection, calls `fetch_page`, and maps the error. This doctest is also in the crate README:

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

let limited = ConnectorError::new("rate_limited", RetryClass::RetryAfter(
    std::time::Duration::from_secs(30),
));
assert!(to_job_error(&limited).is_retryable());
assert!(!to_job_error(&ConnectorError::revoked("token_revoked")).is_retryable());

let page = ConnectorPage::with_cursor(vec!["record"], serde_json::json!({"after": "abc"}));
assert!(page.has_more());
```

Enqueue the next window only when `has_more()` is true. Keep `max_attempts` on every enqueued job. `retryable_after` overrides the delay but not the cap, so a provider that keeps asking for 30 seconds still ends in `failed` with `JobFailureReason::AttemptsExhausted`. The [jobs guide](jobs.md) covers the worker.

### Renew the access token

Many providers accept a refresh token once. If two jobs send the same one, or an answer arrives and nobody stores it, the owner has to connect again. Do not call the token endpoint from a job yourself. Use `TokenRenewals`:

- Copy `TOKEN_RENEWALS_MIGRATION_SQL` from `baukit_integrations::token_renewal::postgres` into a product migration and add the foreign key to your owner table that its docs show.
- When the owner connects, build the secrets with `ProviderTokens::into_secrets` and store them in the vault.
- Implement `TokenProvider` with one request through `baukit-egress`, without retries, and read the answer with `read_token_answer`.
- Build one `TokenRenewals` per provider and process. Call `current(owner_id, scope_id)` before you call the provider. After a 401, call `renew_refused` once.
- Disconnect with `disconnect(owner_id, scope_id)`. A renewal that runs does not bring the connection back.
- At shutdown, after the job runner stopped and before the pool closes, run `shutdown.run_during_drain(renewals.pending().stored())`.

The vault has to implement `VersionedCredentialVault`. `PostgresCredentialVault` does. For your own table, see [Replace only what you read](../../rust/crates/baukit-credential-vault/README.md#replace-only-what-you-read).

| What happened | The owner sees | The next renewal |
|---|---|---|
| `invalid_grant` | connect again | none, until the owner connects again |
| 429, 5xx, a request that did not go out | nothing | the same refresh token after the pause or `Retry-After` |
| no answer, a killed process, a 200 without an access token | nothing at first | the same refresh token after the pause. If the provider had used it, it answers `invalid_grant` |
| `invalid_client` and other refusals of the request | nothing | the same refresh token after the pause, once the operator repaired the setup |

The pause starts at 30 seconds, doubles up to an hour and holds over a restart. Map a `RenewalError` to a job with its `class()` and to the connection with its `health()`. Only `NeedsReconnect` asks the owner to act. The crate README has a [compiled example](../../rust/crates/baukit-integrations/README.md#renew-access-tokens).

Alert on `integration_token_renewals_total` with the outcomes `unreadable`, `misconfigured` and `not_stored`. The owner does not see these.

## Step 5: accept verified webhooks

`verify_webhook(headers, body)` checks the signature before it parses the body. A bad signature returns `WebhookVerificationError::InvalidSignature`. A good signature over an unusable payload returns `InvalidEvent`. Answer `401` to the first and `422` to the second, and add `.route_layer(baukit_http::count_webhooks("<provider>"))` to the route. `webhook_requests_total` then counts them as `revoked` and `permanent`, because they mean different things during an incident. Use the `<name>` of the `[ingress.<name>]` entry as the provider.

A good delivery returns `VerifiedWebhook` with `provider`, `delivery_id`, `signature_digest`, `connection_id`, `job_kind` and `job_payload`. Your store decides whether `delivery_id` was seen before, with `signature_digest` as the fallback key. It reports `WebhookIngestResult::Accepted` or `Duplicate`.

The handler order is fixed by the [integration reliability contract](../platform/integration-reliability.md):

1. Read the bounded raw body.
2. Verify signature, timestamp window and provider context.
3. Deduplicate on the delivery id.
4. In one PostgreSQL transaction, insert the inbox row and call `PostgresJobStore::enqueue_in_transaction`.
5. Respond 2xx only after the commit.

Hold the signing secret as two `LiveSecret` config fields, the current and the previous value, in one `LiveSecretGroup`, and call `current()` once per request. Accept a signature that matches either value. Then you can rotate the secret without a restart. Mount both keys at all times and give them the same value outside a rotation, because a file that is missing at startup has no effect until a restart. The [baukit-config README](../../rust/crates/baukit-config/README.md) shows the group, and `PlatformReceiver` in `baukit-suite` uses it.

Scope the inbox unique key by owner, connection and source event id, not the event id alone. The webhook route takes no bearer, so mount it inside the rate limiter. Add it to your threat model, as `lint/agent-rules.md` requires for every new trust boundary.

## Step 6: show connection health

After each failure, `ConnectionHealth::after_failure(class)` says what the owner should see. Doctest from the crate README:

```rust
use baukit_integrations::{ConnectionHealth, RetryClass};

assert_eq!(
    ConnectionHealth::after_failure(RetryClass::Unavailable),
    ConnectionHealth::Degraded,
);
assert!(ConnectionHealth::after_failure(RetryClass::Revoked).needs_owner_action());
```

Keep a `ConnectionStatus` per connection. Call `succeeded` to clear it and `failed` to record a code and the next retry time. It serializes as snake case, so it can go straight into your status response.

On the client, `connectionStateFromServer` from `@baukit/integrations-client` turns that response into a state, and `reduceConnectionState` applies user actions. It drops `providerDiagnostic` and accepts only a bounded snake_case code. Map `status` and `availableActions` to your own localized copy.

To check a stored token without running an import, implement `CredentialProbe`. It returns `CredentialProbeSuccess` with an `ExternalAccountId`, or a `CredentialProbeError` such as `Revoked`, `MissingScope` or `RateLimited`. Stop reading the response at `MAX_CREDENTIAL_PROBE_RESPONSE_BYTES`.

## Step 7: test with fake providers

`baukit_test::FakeConnector::new(provider, scenario)` scripts six scenarios: healthy, rate limited, unavailable, timeout, revoked and exhausted. The four transient ones fail once and then succeed, so a test proves the handler retries. `Exhausted` fails every time, which is how a test reaches the attempt cap.

Two conformance helpers run against your real adapters:

- `check_credential_probe_conformance` starts a scripted loopback server and runs your probe through the healthy, revoked, missing-scope, rate-limit, timeout, unavailable, malformed and oversized cases.
- `check_postgres_inbox_conformance` runs your webhook inbox against your PostgreSQL schema. It covers first delivery, replay, concurrent replay, rollbacks, and owner and source isolation.

For manual testing, run a WireMock container in a Compose override, as the next section shows. Its `FAKE_SCENARIO` variable takes the same six scenario names.

Add one more test yourself: a callback where a second browser's cookie is denied. That is the integration-level version of the OAuth state test in step 2.

### Run fake providers in Compose

Integration UX is hard to exercise against a live provider. The sandbox needs credentials, rate
limits are real, and a provider will not produce a chosen failure on demand. A WireMock container
in a Compose override serves scripted provider responses, and one environment variable picks which
failure the product's connector returns. Nothing in the generated code depends on it.

Keep the fake stack in a second Compose file so nothing about it can reach a deployed environment.
It is only active when you name it.

```yaml
# compose.fake-providers.yaml
services:
  fake-providers:
    image: wiremock/wiremock:3.13.2
    entrypoint:
      ["/docker-entrypoint.sh", "--root-dir", "/stubs", "--global-response-templating", "--disable-gzip"]
    ports:
      - "127.0.0.1:${FAKE_PROVIDER_PORT:-18081}:8080"
    volumes:
      - ./fake-providers:/stubs:ro
    healthcheck:
      test:
        - CMD
        - curl
        - --fail
        - --silent
        - --output
        - /dev/null
        - http://127.0.0.1:8080/__admin/mappings
      interval: 2s
      timeout: 2s
      retries: 20

  api:
    environment:
      <APP_ENV>__PROVIDERS__FAKE_SCENARIO: ${FAKE_SCENARIO:-healthy}
    depends_on:
      fake-providers:
        condition: service_healthy
```

Run it with `docker compose -f compose.yaml -f compose.fake-providers.yaml up -d`
and tear it down with the same file list plus `down`.

Two URL families, and mixing them up is the usual first failure:

- **Authorization URLs** point at `http://localhost:${FAKE_PROVIDER_PORT}`. The
  browser resolves them, so they must be reachable from the host.
- **Token and API base URLs** point at `http://fake-providers:8080`. The backend
  resolves them inside the Compose network and must not detour through the host.

Bind the published port to `127.0.0.1`. Nothing outside the machine has any
reason to reach a fixture server.

#### FAKE_SCENARIO

`FAKE_SCENARIO` names one scripted outcome for the whole stack. Parse it once,
into an enum with a `healthy` default, and let every consumer read that enum
rather than re-matching the string.

| Scenario | Connector behavior |
|---|---|
| `healthy` | Every call succeeds. |
| `rate_limited` | First attempt is retryable with a retry-after; later attempts succeed. |
| `unavailable` | First attempt is retryable; later attempts succeed. |
| `timeout` | First attempt is retryable; later attempts succeed. |
| `revoked` | First attempt reports the credential as revoked; later attempts succeed. |
| `exhausted` | Every attempt stays retryable, so the attempt cap ends the job. |

The one-shot shape is deliberate. A transient scenario that failed forever would
only ever prove the retry path, never the recovery path. `exhausted` is the
exception because its whole purpose is to reach the terminal `failed` state with
an `attempts_exhausted` reason.

Anything a scenario returns is a fixture. Never reuse one of these tokens,
secrets, or signing values in a deployed environment.

#### Stub mappings

WireMock loads `mappings/` from the mounted directory at startup, so a product
adds a provider by adding a JSON file. Keep them flat.

```text
fake-providers/
└── mappings/
    ├── oauth-authorize.json
    ├── <provider>-token.json
    └── <provider>-profile.json
```

One shared authorize stub covers every provider's browser redirect. With
`--global-response-templating` it echoes the caller's `redirect_uri` and `state`
back, so an OAuth connect flow completes with no provider login at all.

```json
{
  "name": "Fake OAuth authorization redirect",
  "priority": 1,
  "request": {
    "method": "GET",
    "urlPathPattern": "/(provider-a|provider-b)/oauth/authorize"
  },
  "response": {
    "status": 302,
    "headers": {
      "Location": "{{{request.query.redirect_uri}}}?code=fake-code&state={{{request.query.state}}}"
    },
    "transformers": ["response-template"]
  }
}
```

The rest are ordinary request-to-response pairs: a token endpoint returning a
fixed access and refresh token with a far-future expiry, a profile endpoint
returning a fixed identity. The production HTTP serialization still runs against
them, which is the point. Only the peer is fake.

`<APP_ENV>` is the product's environment prefix, the one in the root `.env.example`. Use the fake
provider port from `baukit.toml` `[ports]` when it differs from 18081.

## Reference

- [baukit-integrations README](../../rust/crates/baukit-integrations/README.md)
- [baukit-credential-vault README](../../rust/crates/baukit-credential-vault/README.md)
- [baukit-jobs README](../../rust/crates/baukit-jobs/README.md)
- [baukit-test README](../../rust/crates/baukit-test/README.md)
- [@baukit/integrations-client README](../../typescript/packages/integrations-client/README.md)
- [Integration reliability contract](../platform/integration-reliability.md)
- [ADR 0002: integration connector contract](../adr/0002-integration-connector-contract.md)
- [ADR 0004: integration client contract](../adr/0004-integration-client-contract.md)
- [ADR 0018: credential vault records](../adr/0018-credential-vault-records.md)
- [ADR 0016: outbound HTTP through egress](../adr/0016-outbound-http-through-egress.md)
- Model of the token renewal: [ProviderGrant](../../models/ProviderGrant/README.md)
- OAuth state source: [`rust/crates/baukit-integrations/src/oauth_state/`](../../rust/crates/baukit-integrations/src/oauth_state/mod.rs)
