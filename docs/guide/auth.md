# Add sign-in to a product

At the end of this page your product verifies bearer tokens from OIDC, Clerk or WorkOS, keeps web
refresh tokens on the server behind a cookie, signs in native and command-line clients, and runs
against a local Keycloak realm during development. It is for product developers who generated a
backend with `--auth` or who wire `baukit-auth` into an existing service.

## Pick a provider

`baukit new` takes `--auth oidc`, `--auth clerk` or `--auth workos` with any backend, web or mobile
flavor. Every choice returns the same `baukit_auth::Principal` to handlers, so product code does not
branch on the provider.

```sh
baukit new my-product --backend --web --mobile --auth oidc
```

- `oidc` works with any standards-compliant issuer: Keycloak, Auth0, Entra ID, Zitadel, Cognito or
  Authentik. The verifier is `OidcVerifier`, configured from `OidcConfig`.
- `clerk` verifies Clerk session tokens with `ClerkVerifier`. Clerk tokens carry no `aud` by
  default, so the verifier binds them to an allowlist of authorized parties. It refuses a token with
  an `aud` that `with_audiences` does not name, and so does the WorkOS verifier.
- `workos` verifies AuthKit session tokens with `WorkOsVerifier`, bound to one Application through the
  signed `client_id` claim.

`MultiIssuerVerifier::from_verifiers` accepts tokens from several issuers in one service and routes
each token to exactly one verifier by its `iss`. The constructors and their options are in the
[baukit-auth README](../../rust/crates/baukit-auth/README.md#clerk-and-workos), which compiles every
snippet as a doctest. The generated product's `docs/auth-providers.md` has the per-provider setup:
issuer strings, audiences, client registration and the web and mobile environment variables.

## Verify tokens in the backend

The minimal wiring, from the `baukit-auth` README doctest:

```rust,no_run
use axum::{Router, routing::get};
use baukit_auth::{AuthState, OidcConfig, OidcVerifier, Principal};

# async fn example() -> Result<(), Box<dyn std::error::Error>> {
let config = OidcConfig::keycloak("https://identity.example.com", "products", "orders-api")?;
let auth = AuthState::new(OidcVerifier::discover(config).await?);

async fn me(principal: Principal) -> String {
    principal.subject().to_owned()
}

let _app: Router = Router::new().route("/me", get(me)).with_state(auth);
# Ok(())
# }
```

A handler that takes `Principal` never runs for an unauthenticated request. Axum clones the router
state on every request, so put any large value in your application state behind an `Arc`.

A generated backend loads its settings from `[auth]` in `config/local.toml` and from `<PREFIX>__AUTH__*` environment
variables, where `<PREFIX>` is the product's upper-case environment prefix.

### Restrict the clients with `authorized_parties`

An audience check alone lets any client whose token carries the backend audience call the API. Set
`auth.authorized_parties` to the client IDs allowed to create REST sessions:

```toml
[auth]
authorized_parties = ["my-product-web", "my-product-mobile"]
```

For OIDC a nonempty list calls `OidcConfig::with_allowed_clients`, and a token whose `azp` is
missing or not listed fails. The list is empty by default. The environment key is
`<PREFIX>__AUTH__AUTHORIZED_PARTIES`, a JSON array. Use client IDs, not web origins.

Clerk uses the same key differently. `ClerkVerifier` compares `azp` against the list, which holds
web origins in production and the Keycloak client IDs locally. `auth.allow_missing_azp` accepts Clerk
tokens without `azp`, which native Clerk sessions need. The generated `config/local.toml` sets it to
`true` only when the product has a mobile app. In a product without one, the process refuses to start
in staging and production while the setting is true.

The MCP endpoint has its own verifier and does not read this list. See [the MCP guide](mcp.md).

### Outages are not sign-outs

When the issuer, its JWKS or the token store is unreachable, verification fails as unavailable
rather than as an invalid token. The Axum extractor then answers 503 with the code `unavailable`
and `Retry-After: 5`, without `WWW-Authenticate`, so clients retry instead of signing in again. The [verification outages](../../rust/crates/baukit-auth/README.md#verification-outages)
section of the README lists which failures count. A key set the verifier fetched before stays
usable for known key ids for one hour after a refresh fails (`with_jwks_stale_grace`).

`OidcVerifier::discover` and `BrowserSessionState::discover` retry transient discovery failures
for 60 s and then fail with `DiscoveryBudgetExhausted` or `BudgetExhausted`. The generated API
passes `startup.budget`. `OidcConfig::with_jwks_uri` sets a static JWKS URL and skips discovery.

## Keep web refresh tokens on the server

A browser that stores a refresh token gives it to any script that runs on the page. baukit avoids
that with a backend-for-frontend, decided in
[ADR 0006](../adr/0006-browser-token-handling.md). The browser runs the authorization code flow with
PKCE against the IdP and posts the code and verifier to the API. The API redeems them as the same
OIDC client, stores the refresh and ID tokens encrypted in PostgreSQL, and sets an `HttpOnly`,
`SameSite=Strict` cookie holding `<session id>.<secret>`. The browser keeps only the short-lived
access token in memory.

The routes live under `/auth/session`:

- `POST /auth/session/return` keeps the page with a one-time code that the person signs in from. It puts the route into
  an encrypted `HttpOnly` cookie for 30 minutes and stores nothing. The browser client calls it before it leaves for
  the provider and waits at most 2 seconds.
  [Navigation](navigation.md#a-page-with-a-one-time-code-that-opens-after-the-sign-in) shows how a page uses it. Clerk
  and WorkOS don't.
- `POST /auth/session/exchange` redeems the code. It returns the kept route as `returnRoute` to the tab that has the
  key of the cookie, and deletes the cookie.
- `POST /auth/session/refresh` returns a new access token and rotates the cookie. A rotated cookie
  presented more than 10 seconds later revokes the whole session family once a newer cookie was used.
  A request that arrived before the newer cookie was used, and was held up in the backend, gets `503` instead.
  Until then the responses may have been lost, so for 5 minutes the old cookie still refreshes. An
  access token served to the old cookie reports an expiry inside those 5 minutes, so an open tab
  refreshes in time. A laptop that sleeps or stays offline longer right after a lost response has to
  sign in again. A `401` leaves the cookie alone, because a sign-in in another tab may have replaced it.
- `POST /auth/session/logout` revokes the refresh token at the IdP and returns its end-session URL
  when it has one, and deletes the cookie and a kept page. Every cookie of the session ends it, also one that a newer
  cookie replaced. If that old cookie could not refresh any more, the answer is `204` without the URL. The browser
  client signs out its tabs only after this answer. When the route keeps failing, the app stays signed in and
  says so. After an account deletion the browser client calls this route too, in the background, so
  that the cookie of the deleted account does not stay in the browser.

Every route requires the `X-Baukit-Session: 1` header and an `Origin` from the CORS allowlist.

### What the template renders

A product generated with `--auth oidc` and `--web` or `--pwa` gets the whole setup with the
browser session turned on. The other flavors get the same code with it turned off by default.

| Piece | Generated file |
| --- | --- |
| `baukit-auth` with the `browser-session` feature, and `baukit-ratelimit` with its `browser-session` feature | `backend/crates/<app>-bin/Cargo.toml` |
| `BrowserSessionSettings` and `browser_session_router` | `backend/crates/<app>-bin/src/browser_session.rs` |
| The session table migrations, copied from the crate | `backend/migrations/0008_baukit_auth_browser_sessions.sql`, `0010_baukit_auth_browser_session_record_ids.sql`, `0022` to `0024` and `0045_baukit_auth_erased_sessions.sql` |
| The data keys of the sessions and of erasure hashes, their rotation and its operator route | `backend/crates/<app>-bin/src/data_keys.rs`, `backend/migrations/0021_baukit_data_keys.sql` and `0025_identity_erasure_hash_keys.sql` |
| Local settings with raised rate limits | `config/local.toml`, section `[auth.browser_session]` |
| Chart values | `deploy/values.yaml`, section `browserSession` |
| The web client | `web/src/auth.ts` |

The template sources are under `templates/backend/__auth__/` and `templates/web/__auth__/`.

### The backend feature and its migrations

Enable the feature in the crate that builds the router:

```toml
baukit-auth = { workspace = true, features = ["browser-session"] }
```

The feature pulls in `sqlx-postgres` and the managed data keys of `baukit-credential-vault`. The
migrations `0002` to `0006` in `rust/crates/baukit-auth/migrations/` create the session table and tie
each row to its data key. `0004` needs the tables of `0001_baukit_data_keys.sql` from
`rust/crates/baukit-credential-vault/migrations/`.
A generated product copies them into its own numbered sequence. When you add them by hand, follow
the order in `rust/migrations.toml` and the rules in
[authoring SQL migrations](../migrations/authoring-sql-migrations.md).

The router comes from `baukit_auth::browser_session`. This is the core of
`templates/backend/__auth__/backend/crates/__app__-bin/src/browser_session.rs`:

```rust
let mut config = BrowserSessionConfig::new(
    dependencies.issuer,
    settings.client_id.clone(),
    settings.cookie_name.clone(),
    &settings.public_api_origin,
)?
.with_redirect_uris(settings.redirect_uris.iter().cloned())
.with_idle_timeout(Duration::from_secs(settings.idle_timeout_seconds))?
.with_absolute_timeout(Duration::from_secs(settings.absolute_timeout_seconds))?
.with_insecure_local_cookie(settings.insecure_local_cookie)
.with_rate_limits(settings.rate_limits())?;
```

`BrowserSessionState::discover(config, http, pool, keys, limiter)` reads the IdP discovery document, and
`browser_session::router(state)` returns the routes. `with_internal_issuer` points the backend at a
realm URL that only the backend can reach, which Compose uses for `http://keycloak:8080`.
`keys` are the `ManagedKeys` that encrypt the stored tokens. They live in PostgreSQL and rotate without
a deploy. [Managed keys](../../rust/crates/baukit-credential-vault/README.md#managed-keys) describes the
rotation, and `data_keys.rs` of a generated product runs it with `BrowserSessionRows` for the session rows.

The generated settings default to a 30 day idle timeout and a 90 day absolute timeout. Outside local
development the product refuses to start without `data_keys.root_key` or without the shared Redis
rate-limit store. The rate limits from ADR 0006 are 30 requests per minute plus a burst of 10 per
client IP, and 12 plus 4 per session. Only `config/local.toml` raises them, so end-to-end suites that
sign in many times from one address pass.

Erasure and cleanup are wired too. `PostgresProfileErasure` deletes the subject's session rows, and
the daily [maintenance run](jobs.md#one-run-for-every-purge) deletes ended sessions and old API tokens.

### Sessions during a database outage

The IdP accepts each refresh token once, so a new one that the API cannot store costs the user the
session. The API therefore reserves the session in PostgreSQL before it calls the IdP, keeps the new
token in memory when the commit fails, and tries for 5 minutes to store it. Requests of the session
answer `503` meanwhile and keep the cookie. A commit that hangs answers after 7.5 seconds.

Another instance may only use the old token when the first one is gone. It takes over once the owner
left 7 requests of the session in a row unanswered while the database took their writes. So when a process
dies during its IdP call or while it waits to store a token, the session answers `503` to 7 more requests.
The generated web app leaves the retry to the user, who has to try 7 times. A client that asks every 15
seconds by itself waits about 105 seconds.

Users still sign in again in these cases:

- The process dies after the IdP answered and before the token is stored. On a normal stop the generated
  API waits for the tokens within its drain budget, at the same time as for its background tasks. Your own
  binary does it with `state.pending_rotations().stored()`.
- The database is away for more than 5 minutes after the refresh, or goes away more than twice while a
  request of the session waits.
- One instance alone cannot reach the database while others can. They take it for dead. The same happens
  to an instance whose round trip to the database takes 500 milliseconds or more. Above 100, an instance
  whose connections the database closed stands one outage and not two.
- Its pool has a single connection, or product queries keep the owner waiting for a connection for more
  than about 8 seconds, or more than the pool's `acquire_timeout` if that is shorter (5 seconds by
  default). The owner needs one to answer, and after `acquire_timeout` it queues again at the back.
- Three connections go silent in the middle of an answer within 15 minutes. The instance then borrows no
  connection for its answers until 15 minutes after the first of them, unless PostgreSQL answers on one
  earlier.
- The network between the API and PostgreSQL drops several idle connections without a reset, and the pool
  hands them out one after the other. The owner needs a second for each.
- A failover to an asynchronous replica loses the reservation or the stored token.
- The clock of the database server jumps forward while a request waits, by more than the request is old. The
  session then takes its cookie for a stolen one and ends. Let the time service slew the clock (`makestep` of
  chrony only for the first updates), so that it never jumps while the database runs.

When the network drops connections in the middle of a transaction, or while they wait for the session's
lock, the session is blocked for at most 30 seconds. With an IdP request timeout above 22 seconds it is that
timeout plus 8 seconds. PostgreSQL ends the transactions then, also when your pool sets no
`idle_in_transaction_session_timeout` and no `lock_timeout`. Requests of the session wait meanwhile or get
`503`, and the user stays signed in. A request whose waits add up to more than `http.request_timeout` gets
`504 request_timeout` instead. The connection of a session's
transaction leaves the pool at most 30 seconds after the request sent its last statement on it. The
connection of any other query leaves a pool of `baukit_ops` within `statement_timeout` plus 5 seconds after
the request ended, 34 seconds by default. In the generated worker it is 605 seconds, because its
`statement_timeout` is the job timeout. A pool that you build by hand has no such limit. In every
pool, a connection that the network drops right after its last answer can keep its place for about 15
minutes. An erasure inside your own transaction, like the one in
`PostgresProfileErasure`, keeps your pool's settings. When it runs into your `lock_timeout`, the whole
transaction fails and deletes nothing, and the caller has to send the request again.

Give the pool of the API at least 2 connections. While tokens wait, the owner answers once a second. From 5
connections on it keeps one of them for that, unless `with_max_concurrent_refreshes` leaves none to spare. In
a smaller pool it borrows one, and a query of your product waits for a connection for a second at most. With a
single connection it waits for as long as a refresh takes, with its call to the IdP.

When a commit hangs without an end, a process with a pool of 10 leaves at most 18 more server connections
behind, so size `max_connections` of PostgreSQL for that.

### Chart values

The `baukit-app` chart turns the settings into environment variables. Its defaults, from
`deploy/chart/baukit-app/values.yaml`:

```yaml
browserSession:
  enabled: false
  allowedOrigins: []
  redirectUris: []
  postLogoutRedirectUri: ""
  publicApiOrigin: ""
```

With `enabled: true` the chart sets `AUTH__BROWSER_SESSION__ENABLED`,
`AUTH__BROWSER_SESSION__REDIRECT_URIS`, `AUTH__BROWSER_SESSION__PUBLIC_API_ORIGIN` and, when set,
`AUTH__BROWSER_SESSION__POST_LOGOUT_REDIRECT_URI`. `allowedOrigins` becomes
`HTTP__CORS_ALLOWED_ORIGINS`, so the runtime Secret must not set CORS origins as well. Rendering
fails when `allowedOrigins`, `redirectUris` or `publicApiOrigin` is empty. The web
and API hosts must share a registrable domain, or the backend fails at startup.

`dataKeys.rootKeySecretRef` names the Secret with the root key that wraps the data keys. Create it before
the release, with the output of `openssl rand -base64 32`. The API and the worker read it as
`<PREFIX>__DATA_KEYS__ROOT_KEY`, and with `previousKey` also as `<PREFIX>__DATA_KEYS__PREVIOUS_ROOT_KEY`.
[Replace the root key](../../rust/crates/baukit-credential-vault/README.md#replace-the-root-key) has the
steps of a change.

### The web client

`@baukit/auth-web` holds the browser half. `BrowserSessionClient` runs the redirect, calls the
three routes, and keeps the access token in memory. The generated `web/src/auth.ts`
(`templates/web/__auth__/web/src/auth.ts`) builds it from Vite variables:

```ts
new BrowserSessionClient({
  apiBaseUrl,
  issuer:
    typeof configuredIssuer === 'string'
      ? configuredIssuer
      : `http://localhost:8081/realms/${PRODUCT_NAME}`,
  clientId: typeof configuredClientId === 'string' ? configuredClientId : `${PRODUCT_NAME}-web`,
  redirectUri: `${window.location.origin}/`,
  // scopes, audience and resource follow
});
```

Call `handleCallback()` after the IdP redirect, `restore()` on load, and `getAccessToken()` before
each API call. Only a 401 from refresh signs the browser out. Network errors, 429 and 5xx reject
with a retryable error and keep the account hint, so an offline reload still opens the right local
data. Session calls are the only requests sent with `credentials: 'include'`.

A sign-in can wait up to 45 seconds for another tab and then up to 20 for the backend. The generated app reads
`hasCallback()` and shows "Finishing sign-in" meanwhile. When a reload stops it, the next page load says that the
sign-in did not finish.

When another tab signs in as another account, the client ends the old account's session in this tab and
emits `onSessionExpired` with the reason `account_changed`. `getAccessToken()` resolves `undefined` for a
call that began under the old account. `useSessionEvents` in the generated `web/src/auth-session.ts` closes
the old account's data and loads the new account. The
[auth-web README](../../typescript/packages/auth-web/README.md) documents tabs, storage keys and
failure handling.

The option `locale` sends the language of the app to the sign-in page as `ui_locales`. The generated web and mobile
apps set it. Keycloak follows it only when the realm allows it:

```json
{ "internationalizationEnabled": true, "supportedLocales": ["en", "de"], "defaultLocale": "en" }
```

The generated development realm does not set these fields, so its page stays English until you add them. A language
that the person picks on the page itself wins. Clerk and WorkOS document no such parameter, so their clients send none.

Clerk and WorkOS web apps use the provider SDK in production builds. Their development builds sign
in against the local Keycloak realm through the same `/auth/session` routes, which is why
`config/local.toml` enables the browser session for every provider. Hosted-session providers are
out of scope for the backend-for-frontend in production, as ADR 0006 section 6 explains.

## Authenticate to the provider and rotate the credential

A backend is an OAuth client itself when it redeems codes, introspects MCP tokens or deletes accounts.
Each of those clients names its method in configuration:

- `auth.browser_session.client_auth` for the browser session. The default is `none`.
- `mcp.introspection_client_auth` for `KeycloakIntrospectionPolicy`.
- `auth.identity_admin_client_auth` for `KeycloakAccountDeleter`.

The [migration page](../migrations/oauth-client-auth.md#configuration) lists the keys that each method
needs. Use `none` only for a public client with PKCE. Introspection and account deletion refuse it.

Clerk and WorkOS account deletion uses the provider's API with an API key instead, set in
`auth.identity_admin_client_secret`.

| Provider | Method to pick | Credential that remains | Rotate with overlap |
| --- | --- | --- | --- |
| Clerk | `client_secret_basic`. Clerk's [sample metadata](https://clerk.com/docs/guides/configure/auth-strategies/oauth/how-clerk-implements-oauth) lists it and `none`. | The OAuth application's client secret, and the Secret Key for account deletion. | Secret Key: yes, Clerk [supports multiple active Secret Keys](https://clerk.com/docs/guides/secure/rotate-api-keys). Client secret: [`rotateSecret()`](https://clerk.com/docs/reference/backend/oauth-applications/rotate-secret) replaces it and its page names no overlap, so plan for a gap. |
| WorkOS | `client_secret_post`. The [token endpoint](https://workos.com/docs/reference/workos-connect/token) reads the secret from the body, and the [metadata](https://workos.com/docs/reference/workos-connect/metadata) also lists `client_secret_basic` and `none`. | The Connect application's client secret, and the API key for account deletion. | Client secret: yes, an application can have [up to 5 credentials](https://workos.com/docs/authkit/connect), which do not expire. [Create and delete them](https://workos.com/docs/reference/workos-connect/applications/client-secrets) in the API. API key: yes, you can [generate additional keys and revoke or expire old ones](https://workos.com/changelog/api-key-management). |
| Keycloak | `client_assertion_file` when Keycloak trusts the cluster's ServiceAccount tokens. Otherwise `client_secret_basic`. Keycloak [accepts the secret in the header or the body](https://www.keycloak.org/docs/26.8.2/server_admin/#_client-credentials). | With the assertion file, no stored client secret. With a secret method, the client secret. | Assertion file: nothing to rotate by hand. Client secret: only with a [rotation policy](https://www.keycloak.org/docs/26.8.2/server_admin/#_secret_rotation), which keeps up to two secrets active. Without it there is a gap. |
| Other OIDC issuers | A method from `token_endpoint_auth_methods_supported` in the issuer's discovery document. Without that list, [RFC 8414](https://www.rfc-editor.org/rfc/rfc8414.html#section-2) means `client_secret_basic`. `client_assertion_file` needs `private_key_jwt` in the list and an issuer that trusts the token in the file. | The client secret, unless you use an assertion file. | Read the issuer's documentation. Plan for a gap when it does not promise two valid secrets. |

### Let Keycloak accept two secrets

Client secret rotation is a [supported feature, enabled by default](https://www.keycloak.org/server/features)
in Keycloak 26.8.2, not a preview. It does nothing until the realm has a client policy with the
`secret-rotation` executor. Set these values in the executor:

- `Rotated secret expiration` is how long the old secret still works. Make it longer than your Secret
  needs to reach the pods. With `0`, Keycloak removes the old secret at once.
- `Secret expiration` gives every new secret an end date too. Rotate before that date. Keycloak does
  not rotate in the background.

Update an existing client once after you create the policy, because
[the policy applies to it only then](https://www.keycloak.org/docs/26.8.2/server_admin/#rules-for-client-secret-rotation).

### Rotate with overlap

1. Create the second secret or key at the provider. For Keycloak, choose `Regenerate Secret`.
2. Write the new value into the runtime Secret under the same key. With the default
   `config.secretDelivery: files` the API and the worker load it without a restart. With `env` they
   need one.
3. [Check the rotation](#check-a-rotation).
4. Delete the old secret or key at the provider. Keycloak expires it for you.

### Rotate without overlap

The client fails from the moment the provider drops the old secret until the new file is in the pod.
That takes as long as your Secret needs to reach the cluster, plus the
[kubelet's sync period and cache delay](https://kubernetes.io/docs/concepts/configuration/secret/).
Writing the Secret first does not help, because the provider then refuses the new value. Change the
provider, then the Secret right after it, at a quiet time.

During the gap:

- The browser session answers 503 for code exchange and refresh. Sessions stay, and refresh works again
  afterwards. A user whose sign-in failed has to start it again.
- MCP requests answer 503 `authentication_policy_unavailable`, except for tokens in the introspection
  cache.
- Account deletions wait. The worker retries a deletion that the provider refused with a 401, up to
  `max_attempts`. Keycloak deletions go on until the cached admin token runs out and wait after that.
  The generated product makes 100 attempts with random delays, about 3.8 hours on average and at most
  7.6 hours. A longer gap fails the operation, and
  [the erasure README](../../rust/crates/baukit-erasure/README.md#identity-deletion-worker) says how to
  rerun the job.
- API pods that are ready stay ready. Their `identity_provider_probe` diagnostic fails, and
  `readiness_check_status{check="identity_provider_probe"}` is `0` until the provider accepts the
  credential again.
- An API pod that starts in the gap does not become ready, because its `identity_provider` readiness
  check needs one successful probe. Do not roll out during the gap. `local` skips both checks.

Once the pod has the new file, the next OAuth request recovers by itself. When the provider refuses the
client, baukit rereads the secret files and sends the request once more if the secret changed. It does
not wait for the 10 second reload. API keys have no such retry and follow the reload. With
`config.secretDelivery: env` the gap lasts until the restart.

### Check a rotation

The reload shows that the pods have the new value. Each API and worker pod logs `secrets reloaded` with
the file names and raises `secret_reloads_total{outcome="changed"}`. `secret_reload_rejected` is `1`
while a pod refuses its files, and the
[runbook](../runbooks/app/secret-reload-rejected.md) covers that case.

The reload does not show that the provider accepts the value. Use it once:

- Sign in and reload the page for the browser session, or call an MCP tool with a fresh token for
  introspection.
- For account deletion, check that the `identity_provider_probe` diagnostic in `/readyz` passes. Each
  API pod calls the provider with the credential every 15 seconds, and `/readyz` shows the last result.
  Do not look at `identity_provider`, which stays green after its first success. Keycloak's deleter
  reuses its admin token until shortly before that token expires, so wait for one token lifetime.
- Search the logs for `OAuth client authentication failed`. The line has the `client_id`, the `method`
  and the provider's `error`. No metric counts these failures.
- Clerk shows when each Secret Key was [last used](https://clerk.com/docs/guides/secure/rotate-api-keys),
  and WorkOS returns
  [`last_used_at`](https://workos.com/docs/reference/workos-connect/applications/client-secrets) for
  each client secret. Delete the old one only when its time stops moving.

### What stays after a move to `client_assertion_file`

The method removes the client secret, not every credential:

- The token file is a credential. Anyone who copies it can use it until it expires. The chart mounts one
  with `serviceAccount.projectedToken`, and the kubelet renews it. baukit reads the file on each request.
- The Clerk Secret Key and the WorkOS API key stay, because account deletion calls their APIs and not
  an OAuth token endpoint.
- The Keycloak deletion client needs no secret, but it keeps its `realm-management` role. Whoever holds
  its token can delete users.
- `auth.browser_session.credential_keys` stays. It encrypts the refresh tokens in PostgreSQL, and a new
  keyring needs a restart.

The Keycloak side is in "ServiceAccount tokens as client assertions" in the
[Keycloak base README](../../deploy/platform/keycloak/README.md#serviceaccount-tokens-as-client-assertions).
[ADR 0040](../adr/0040-oauth-client-authentication.md) has the reasons.

## Sign in native apps and command-line tools

Mobile apps use `@baukit/auth-native`. `createExpoOidcClient` runs authorization code with PKCE
through `expo-auth-session`, keeps the session in `expo-secure-store`, rotates refresh tokens and
takes the subject from UserInfo, never from an unverified ID token. Clerk and WorkOS have their own
adapters in the same package. `locale` works as in [the web client](#the-web-client). See the
[auth-native README](../../typescript/packages/auth-native/README.md).

A signed-in person can start the generated app without network. It opens the local data of the profile that
the server confirmed last for the same account, and closes it when the server answers 401 or 403. An account
that was revoked keeps this data on a device until that device reaches the server once.

Work that can outlive a sign-in needs `@baukit/auth-native/account`. `createAccountSession(client, subject)`
returns a token only while its account is signed in, and signs out only that account. The generated app uses
it to delete a profile. `PushRegistration` and `AccountAnalytics` do the same for push and analytics, and
`PurchaseSession` from `@baukit/purchases-core` for the store. A call for an account that is gone rejects, and
`isAccountChanged(error)` tells it from a failure.

Lab builds of the mobile app sign in against a realm on the lab's identity provider. `LAB_REALM` in
`mobile/src/product.ts` names it, and `buildVariantFrom` from `@baukit/api-runtime` takes it as `labRealm`. The
realm is the one the lab API trusts, also when several products share it.

Command-line tools and local agents use the device flow in `@baukit/auth-node`.
`DeviceFlowClient` from `@baukit/auth-node/device-flow` shows a verification URL and user code,
caches tokens per namespace and can take a token from the environment instead. See the
[auth-node README](../../typescript/packages/auth-node/README.md#device-flow-client).

## Say who may use each route

A session has the full rights of its user. An API token, a connected AI assistant and every other
caller has only its permissions. `baukit_auth::access` holds the table that names each route once as
public, for sessions only, or with the permissions it needs. A documented operation without a rule
stops the start, and any other route without a rule answers 403.

A generated backend has its rules in `access.rs` of its `-api` crate. `protect_routes` puts the
router and every router that is merged late behind them. `backend/permissions.json` lists the
permissions, `make openapi` writes it, and `backend/tests/composed/access.rs` fails when a route has no
rule or the file is stale. A backend without sign-in has no principal, so it has no rules.

With `OidcVerifier`, name your own apps with `OidcConfig::with_first_party_clients`. Without the
list every token counts as an agent's. In a generated backend that is `auth.first_party_clients`, or
`<PREFIX>__AUTH__FIRST_PARTY_CLIENTS` as a JSON array. It defaults to the web and mobile clients of
the generated realm, and the client of an enabled browser session always counts. When your own app
gets 403 `permission_denied` on `/me` or 403 `grant_required` on other routes, compare the `azp` of
its token with this list. Clerk and WorkOS session tokens carry a `sid` claim and need no list.

In a test, `baukit_test::assert_access_table(&router, &table, &document)` calls every route of the
table without the right it needs. It names each handler that sits outside the layer. If the app
limits the writes of each account, use `assert_access_table_with_callers`, which takes a new account
for each request. The
[permissions section](../../rust/crates/baukit-auth/README.md#permissions) of the README has
the table, the layer order and the rules for each provider.

## Let users limit and revoke AI assistants

`ClientGrantService` keeps one grant for each OAuth client that an account connected. A new client
gets the read permissions that the product names as defaults, for 90 days. The user can change,
revoke and reconnect it, and the service reads the row on every request.

Three places use the grant:

1. `check_client_grant` in front of `enforce_access` for REST.
2. `baukit_mcp::ClientGrantPolicy` around the authentication policy of `/mcp`.
3. `Caller::recheck` in each write transaction, after its own statements and before it records an audit
   entry. Without it, a request that waited can still write after the revoke. It also covers a revoked
   API token. With a token table of your own, use `Caller::recheck_own_token`.

The same recheck counts the writes of a client and of an API token against `write_limit_per_day`. A
write above it gets 429 `grant_limit_reached` with `limit`, `resetsAt` and `manageUrl`, and the count
starts again at midnight UTC. Without a limit the user sets, there is none. **A write method that does
not call the recheck is neither counted nor limited.** The
[baukit-auth README](../../rust/crates/baukit-auth/README.md#daily-write-limit) has the details.

A method that spends credits calls `Caller::reserve_spend` instead of the recheck. It also counts the
units against `spend_limit_per_day`, before the hub reserves them. The
[order of the steps](../platform/platform-receiver.md#a-daily-spending-limit) covers a refusal and a crash.

The user can also say "ask me first" for a permission that deletes, sends or spends. The agent then gets 202
`approval_required`, and the action waits for the user. Only a session of that user can approve it. The
[baukit-auth README](../../rust/crates/baukit-auth/README.md#ask-the-user-first) has the rules.

The user can limit a client or an API token to chosen objects, for example one notebook. A route takes part once it
carries `Access::selects` and all its queries filter by `Caller::selection`. Every other route answers 403
`selection_unsupported` to such a credential, and an object that is not chosen is a 404. The
[baukit-auth README](../../rust/crates/baukit-auth/README.md#limit-a-credential-to-chosen-objects) has the steps.

A client without the needed grant gets `grant_required` with the address of the settings page, and does
not sign in again.

A generated backend has the table, the three places and the routes: `GET /agent-grants`, `PATCH` and
`DELETE /agent-grants/{id}` and `POST /agent-grants/{id}/reconnect`, for sessions only.
`GET /permissions` lists what a grant can name, and `within` names the object type that can limit a permission.
`resources` in the same two requests chooses the objects, and `GET /selectable/{type}` lists what the user can choose.
The item permissions are `within` the type `item`: get, list, update and delete reach only the chosen items, and create
and sync answer `selection_unsupported`. `writeLimitPerDay` and `spendLimitPerDay` in
`PATCH /agent-grants/{id}` and in `POST /api-tokens` set the limits. A `PATCH` without one keeps that
limit, and `null` removes it. The settings pages for web and phone show and change both limits. They ask for a
spending limit as soon as somebody allows a permission with the action `spend`. Every write method takes the `Caller` first and
calls `credentials::recheck` in its transaction. `backend/tests/credentials.rs` shows the rules on
PostgreSQL.

`auth.manage_url` is the address of the settings page, `https://<web app>/settings/permissions`. Outside
`local` the API does not start without it. A product with only a phone app sets an `https` link that
opens the app on that page, a universal link on iOS and an App Link on Android. A custom scheme is
refused.

For a table of your own, see the
[README section](../../rust/crates/baukit-auth/README.md#connected-oauth-clients), which has the rules
and the SQL.

## Accept personal access tokens

A cron job or a script cannot run an interactive login. `ApiTokenService` issues personal access
tokens, stores only their SHA-256 digest and compares in constant time. `ApiTokenVerifier` wraps
the OIDC verifier, so one `Authorization: Bearer` header accepts both kinds and handlers read
`Principal::api_token` and `Principal::grants` when they need to tell them apart.

From the README doctest:

```rust
let tokens = ApiTokenService::with_format(store, ApiTokenFormat::new("acme_")?);

// Return the secret in the creation response; it cannot be recovered later.
let expires_at = Timestamp::now() + SignedDuration::from_hours(90 * 24);
let request = NewApiToken::new("CI deploy", ["builds:write"], expires_at);
let issued = tokens.issue(owner_id, request).await?;
assert!(issued.secret.starts_with("acme_"));

let _auth = AuthState::new(ApiTokenVerifier::new(tokens, oidc));
```

Every token needs at least one permission such as `builds:write` and an expiry at most 365 days away.

A generated backend accepts these tokens on every REST route whose permission they have, whichever
identity provider signs people in. `GET` and `POST /api-tokens` and `DELETE /api-tokens/{id}` are for
sessions only. An account has at most 20 active tokens. The marker of the tokens and the limit are
constants in `credentials.rs` of the `-bin` crate. `/mcp` takes OAuth tokens only. To accept API tokens
there, see [personal access tokens in the MCP guide](mcp.md#personal-access-tokens).

## Run a local Keycloak

Every `--auth` flavor renders a development Keycloak realm, not only OIDC. The realm lives in
`keycloak/realm.json`, `keycloak/realm-policy.json` and `keycloak/reconcile.json`, and Compose starts
Keycloak on host port 8081 unless the product sets a port offset.

- For `oidc`, the realm is the issuer the product uses locally.
- For `clerk` and `workos`, client protocol mappers make the realm issue tokens shaped like the
  provider's. `config/local.toml` points `auth.issuer` and `auth.jwks_uri` at the realm, so local
  development runs the production verifier. Production replaces both through environment variables.

The commands, from the generated `Makefile`:

```sh
make dev                # start Keycloak and Redis, check the realm policy, reconcile the realm
make db-up              # start PostgreSQL and create or repair the role of the app login
make keycloak-policy    # check the realm against keycloak/realm-policy.json
make keycloak-reconcile # repair a retained Keycloak volume
```

Sign in as `test` with the password `development-password`. These credentials exist only in the
development realm. Keycloak runs on developer machines and in end-to-end tests. baukit ships no
production Keycloak deployment, so a deployed product points at an external issuer. The generated
`docs/auth-providers.md` explains how to remove the local realm when you use one.

## Reference

- [baukit-auth README](../../rust/crates/baukit-auth/README.md)
- [`@baukit/auth-web` README](../../typescript/packages/auth-web/README.md)
- [`@baukit/auth-native` README](../../typescript/packages/auth-native/README.md)
- [`@baukit/auth-node` README](../../typescript/packages/auth-node/README.md)
- [ADR 0006: browser token handling](../adr/0006-browser-token-handling.md)
- [ADR 0017: identity providers and bearer verification](../adr/0017-identity-providers-and-bearer-verification.md)
- [ADR 0040: OAuth client authentication](../adr/0040-oauth-client-authentication.md)
- [Template provider setup](../../templates/backend/__auth__/docs/auth-providers.md)
- [Template browser session module](../../templates/backend/__auth__/backend/crates/__app__-bin/src/browser_session.rs)
- [Template local configuration](../../templates/backend/__auth__/config/local.toml)
- [Chart values](../../deploy/chart/baukit-app/values.yaml)
- [Authoring SQL migrations](../migrations/authoring-sql-migrations.md)
- [Auth verifier hardening migration](../migrations/auth-verifier-hardening.md)
- [OAuth client authentication migration](../migrations/oauth-client-auth.md)
- [The MCP guide](mcp.md)
- [The privacy guide](privacy.md)
