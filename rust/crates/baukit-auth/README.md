# baukit-auth

`baukit-auth` verifies OIDC access tokens against any standards-compliant issuer, issues and checks
personal access tokens, and extracts a `Principal` in Axum handlers. Provider-specific claims never
escape the verifier.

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

## Clerk and WorkOS

The provider adapters apply the token rules that a generic OIDC verifier cannot
infer. They still use the same local JWKS cache and return the same `Principal`.
No provider secret or vendor SDK is needed for request verification.

Clerk session tokens use the instance Frontend API URL as their issuer and carry
no `aud` by default. Pass every web origin that can obtain a session token. If the token
contains `azp`, `ClerkVerifier` requires an exact allowlist match. It refuses
OAuth access tokens, which have a `client_id` claim or the header `typ: at+jwt`,
and machine-to-machine tokens, whose subject starts with `mch_`. It also maps the
Clerk v2 active organization from `o.id`.

```rust,no_run
use baukit_auth::{AuthState, ClerkVerifier};

# fn example() -> Result<(), Box<dyn std::error::Error>> {
let verifier = ClerkVerifier::new(
    "https://example.clerk.accounts.dev",
    ["https://app.example.com", "http://localhost:5173"],
)?;
let _auth = AuthState::new(verifier);
# Ok(())
# }
```

WorkOS AuthKit session tokens also omit `aud`. `WorkOsVerifier` binds them to
one Application through the signed `client_id` claim and maps `org_id`.

```rust,no_run
use baukit_auth::{AuthState, WorkOsVerifier};

# fn example() -> Result<(), Box<dyn std::error::Error>> {
let verifier = WorkOsVerifier::new("client_01ABCDEF")?;
let _auth = AuthState::new(verifier);
# Ok(())
# }
```

Use `WorkOsVerifier::with_issuer` with a custom AuthKit domain. Both adapters
also have `from_jwks_uri` constructors for WorkOS Emulate, private JWKS
proxies, and deterministic tests. Keycloak and other standard OIDC issuers
continue to use `OidcVerifier::discover`.

Neither provider puts `aud` in its session tokens by default, so both adapters
refuse a token that has one with `WrongAudience`. It was made for another
service. When your Clerk or WorkOS JWT template writes `aud`, name the audience
with `with_audiences`. The adapter then rejects a token whose `aud` is missing or
names none of them. `ClerkOAuthVerifier` and `ClerkMcpVerifier` do not check
`aud`, because Clerk can put the requested resource there. `ClerkOAuthVerifier`
takes the list of OAuth clients it accepts. List only clients that are dedicated
to the one resource it protects. `with_profile_claims` copies named profile
claims, described below.

```rust,no_run
use baukit_auth::{
    ClerkVerifier, IssuerVerifier, MultiIssuerVerifier, OidcConfig, OidcVerifier, WorkOsVerifier,
};

# async fn example() -> Result<(), Box<dyn std::error::Error>> {
let clerk = ClerkVerifier::new("https://example.clerk.accounts.dev", ["https://app.example.com"])?
    .with_audiences(["orders-api"])?
    .with_profile_claims(["email", "email_verified"]);
let workos = WorkOsVerifier::new("client_01ABCDEF")?;
let keycloak = OidcVerifier::discover(OidcConfig::keycloak(
    "https://identity.example.com",
    "products",
    "orders-api",
)?)
.await?;

let _verifier = MultiIssuerVerifier::from_verifiers([
    IssuerVerifier::from(keycloak),
    clerk.into(),
    workos.into(),
])?;
# Ok(())
# }
```

`MultiIssuerVerifier::from_verifiers` routes on the token's unverified `iss` to
exactly one configured verifier, which then runs its own provider checks. Two
verifiers with the same issuer fail with `MultiIssuerError::DuplicateIssuer`.

Any state implementing `FromRef<AuthState>` lets handlers take `Principal` as an extractor. An
unauthenticated request never reaches the handler body.

## Authentication before request middleware

Use `establish_principal` when middleware needs the identity before route extractors run. It verifies
a presented bearer credential and stores `Principal` in request extensions. The route extractor then
reuses that value without a second verification.

```rust
use axum::{Router, middleware, routing::get};
use baukit_auth::{AuthState, IdentityVerifier, Principal, establish_principal};

# fn example(verifier: impl IdentityVerifier + 'static) {
let auth = AuthState::new(verifier);
let app: Router = Router::new()
    .route("/me", get(|principal: Principal| async move {
        principal.subject().to_owned()
    }))
    .with_state(auth.clone())
    .layer(middleware::from_fn_with_state(auth, establish_principal));
# let _ = app;
# }
```

The middleware lets a request with no `Authorization` header continue. This supports anonymous
routes and an inner client-IP safety limit. If the header is present but malformed, invalid, or
expired, the middleware returns the existing `unauthenticated` envelope and does not call inner
middleware. The verifier can be an `OidcVerifier`, `MultiIssuerVerifier`, `ApiTokenVerifier`, or any
product adapter that implements `IdentityVerifier`.

A rejected bearer token gets an RFC 6750 challenge with one of two fixed descriptions, so a client
can refresh on expiry without reading the body:

```text
WWW-Authenticate: Bearer error="invalid_token", error_description="expired"
WWW-Authenticate: Bearer error="invalid_token", error_description="invalid"
```

Every other verification failure maps to `invalid`. The header never carries claim values, the
issuer, or the verifier's error text. A request without credentials gets a bare `Bearer` challenge.

## Principal claims

`OidcVerifier::discover` finds the issuer's JWKS endpoint through standard discovery and validates
signatures, issuer, audience, and expiry. The principal carries the subject,
issuer and verified login time. `PrincipalClaimMapping` selects its additional
context.

### Startup and key outages

`OidcVerifier::discover` and `BrowserSessionState::discover` retry transient
discovery failures with jittered backoff for the startup budget, 60 seconds by
default (`with_startup_budget`). After that, discovery fails with
`DiscoveryBudgetExhausted` or `IdpDiscoveryError::BudgetExhausted`, holding the
last error. An issuer mismatch or an invalid document fails at once.
`OidcConfig::with_jwks_uri` sets the JWKS URL directly, so the verifier starts
without contacting the issuer. Use it in production.

A JWKS is fresh for the cache TTL (300 seconds) and then usable for the stale
grace (one hour, `with_jwks_stale_grace` or `with_jwks_stale_window`). Past the
TTL one request waits for the refresh and every other request with a known key
id keeps using the stale keys. When the refresh fails, that request uses them
too. An unknown key id forces a refresh at most once per cooldown across all key
ids (30 seconds, `with_jwks_refresh_cooldown`) and otherwise fails with
`UnknownKeyId`. The cooldown counts from the end of the last fetch.

A fetch runs in its own task, so a client that disconnects does not stop it, and
a request that needs its result waits for it. When it fails, every waiting
request and every request that needs a fetch during the cooldown get that error:
`is_unavailable()` for a timeout or a 5xx, `is_misconfigured()` for a 404 or an
invalid document.

At most 256 requests per verifier wait for a fetch, a quarter of the default
concurrency limit of `baukit-http`. A request above that gets an error where
`is_unavailable()` is true, so a provider that hangs cannot use up the server's
concurrency. Keep that limit well above 256 when you lower it. A request waits
for at most the request timeout plus 5 seconds. A fetch that takes longer counts
as failed since it started, another fetch may replace it, and its late answer
never overwrites a newer set. When the runtime that ran a fetch shuts down,
requests on other runtimes start a new one without a cooldown.

A browser session survives a refresh while the key set cannot be fetched, answers
with an error status or is invalid. The refresh keeps the previous ID token until a
later refresh brings one that can be verified. A refreshed ID token with a wrong
signature or another subject still fails.

Once the grace has passed and the issuer is still down, verification fails with
an error where `is_unavailable()` is true, which the extractor answers with
`503 unavailable`. `auth_key_cache_requests_total{source="oidc",result}`
counts lookups by `fresh`, `stale`, `fetched` and `failed`.

### Reusing the key cache

`KeySetCache<S>` is the same cache for any signing-key source. Implement
`KeySource` (`fetch` returns a `KeySet`, and `BTreeMap<String, K>` already is
one), pick a `StalePolicy` and a static metric label, and call `key_for(kid)`:

```rust,ignore
let cache = KeySetCache::new(source, StalePolicy::new(fresh, stale, cooldown), "ticket");
let key = cache.key_for(&kid).await?;
```

`KeyLookupError::UnknownKeyId` means no current set has the id,
`Fetch(error)` means the fetch failed with nothing usable cached, and
`Unavailable` means a recent failure is still cooling down. One lookup per failed
fetch gets the error, the others get `Unavailable`. So does a lookup above the
bound of 256 waiting ones, or one that waited 15 seconds. The lookup that finds a
stale key does not wait for the refresh. The cache needs a tokio runtime with
time enabled.

`Principal::authenticated_at()` returns the verified numeric `auth_time` as a
UTC timestamp for OIDC, Clerk, and WorkOS tokens. A missing claim returns `None`,
as do internal principals. API-token principals return the token's `created_at`.
Minting a token needs an admitted session, so tokens issued before an erasure
stay fenced and tokens issued after re-onboarding pass. `ApiTokenVerifier` uses the token
owner id as the subject. Products that store tokens against an internal user id give the service an
`ApiTokenAuditAccount` with `with_audit_account`, and the principal gets the subject that it resolves. A present claim must be a non-negative
integer and cannot be in the future beyond the configured clock skew. It is
reserved and is not copied into selected profile claims. Trusted adapters can
set it with `with_authenticated_at`. Use this session login time for erasure
fences; refresh changes `iat` but keeps `auth_time`.

Clerk session tokens have no `auth_time`. To permit re-onboarding after Retain
erasure, a product must add it through a Clerk JWT template. Use the time this
session authenticated and keep it unchanged on refresh. Never use user-level
values such as `{{user.last_sign_in_at}}`. A sign-in on another device would
advance that value and admit an old pre-erasure session. Baukit does not map
another Clerk claim automatically.

Map the provider's OAuth client claim when a route needs a client allowlist:

```rust
use baukit_auth::{OidcConfig, Principal, PrincipalClaimMapping};

# fn example() -> Result<(), Box<dyn std::error::Error>> {
let config = OidcConfig::new("https://identity.example.com", "orders-api")?
    .with_principal_claims(PrincipalClaimMapping::new().client_id_claim("azp"));
# let _ = config;
# Ok(())
# }
fn permits_app_client(principal: &Principal) -> bool {
    principal.issuer().is_some()
        && principal.api_token().is_none()
        && principal.client_id() == Some("orders-mobile")
}
```

The verifier reads the configured claim only after signature, issuer, audience,
expiry and not-before checks pass. An absent or null claim yields `None`; an
empty string or another JSON type fails with `InvalidPrincipalContext`. Values
are preserved exactly, without trimming or case conversion. Unconfigured
claims remain private. API-token and internal principals have no client ID.
Client IDs identify OAuth clients, not users or organizations. A client
allowlist does not prove that a public client is running an unmodified app.

### Scopes and profile claims

`Principal::scopes` holds the verified OAuth scopes. The verifier reads the RFC 9068 `scope` claim by
default and splits it on whitespace. `PrincipalClaimMapping::scope_claim("scp")` reads another
top-level claim instead, and an array of strings works as well as a space-delimited string. A missing
or null claim gives an empty set. Any other shape fails with `InvalidPrincipalContext`, so a malformed
scope claim cannot quietly become "no scopes".

`PrincipalClaimMapping::profile_claims` names the profile claims a product wants, such as `email`,
`email_verified`, `name`, or `picture`. `Principal::profile_claim` returns each one as
`ProfileClaim::String` or `ProfileClaim::Bool`. A selected claim with another JSON type is left out
instead of failing the login, which also means a string `"true"` in `email_verified` never reads as
verified.

```rust
use baukit_auth::{OidcConfig, Principal, PrincipalClaimMapping, ProfileClaim};

# fn example() -> Result<(), Box<dyn std::error::Error>> {
let config = OidcConfig::new("https://identity.example.com", "orders-api")?.with_principal_claims(
    PrincipalClaimMapping::new().profile_claims(["email", "email_verified"]),
);
# let _ = config;
# Ok(())
# }
fn verified_email(principal: &Principal) -> Option<&str> {
    let verified = principal.profile_claim("email_verified").and_then(ProfileClaim::as_bool);
    if verified != Some(true) {
        return None;
    }
    principal.profile_claim("email").and_then(ProfileClaim::as_str)
}
```

Handing the raw claim set to product code is how a service quietly becomes Keycloak-only. Someone
reads `realm_access.roles` in a handler because it is right there, and swapping the identity provider
becomes a migration instead of a config change. Narrowing at the boundary keeps that decision explicit
and reviewable.

`MultiIssuerVerifier` accepts tokens from several issuers at once, which is what a migration between
providers actually needs.

## Permissions

`baukit_auth::access` decides which routes a caller may use. A caller may do what the user may do,
the grant allows and the token carries, all three. The user's own session keeps the full rights of
the user. Every other caller is an agent and has only its permissions.

A permission is `<resource>:<action>` with one of the actions `read`, `write`, `delete`, `send`,
`spend` and `fetch`. `send` reaches another person, `spend` costs money or credits, and `fetch` loads
an address the caller chose. No permission includes another, so `notes:write` does not allow
`notes:read`. The same text is the OAuth scope and the stored permission of an API token.

```rust
use axum::{Router, http::Method, middleware};
use baukit_auth::{
    AuthState, IdentityVerifier,
    access::{Access, AccessTable, AccessTableError, Permission, Route, enforce_access},
    establish_principal,
};
use utoipa::openapi::OpenApi;

const NOTES_READ: Permission = Permission::new("notes:read");

const ROUTES: &[Route] = &[
    (Method::GET, "/v1/notes", Access::Granted(&[NOTES_READ])),
    (Method::GET, "/v1/me/export", Access::SessionOnly),
    (Method::GET, "/healthz", Access::Public),
];

fn protect<V: IdentityVerifier>(
    routes: Router,
    document: &OpenApi,
    auth: AuthState<V>,
) -> Result<Router, AccessTableError> {
    let table = AccessTable::new(ROUTES, document)?;
    Ok(routes
        .route_layer(middleware::from_fn_with_state(table, enforce_access))
        .layer(middleware::from_fn_with_state(auth, establish_principal)))
}
```

`AccessTable::new` fails when an operation of the OpenAPI document has no rule, when two rules name
the same route, and when a permission is malformed or missing. Return the error from the start of the
service. A route that the document leaves out and the table does not name answers 403 to everyone,
also to a session. Add the layer to the outermost router after the last route, and keep CORS outside
it, because a preflight request has no rule. A rule may name a route that is not in the document.

`Permission::on_by_default` marks a read that is harmless for every user. `baukit-mcp` asks a new AI
assistant for these permissions first. `AccessTable::new` refuses the mark on any other action.

`baukit_test::check_access_table` calls every route of the table without its right and names each
handler that sits outside the layer. `AccessTable::rules` lists the rules for a check of your own, and
`AccessTable::rule` finds the one of a method and a matched path. It returns `None` for an unknown route.

`document_access` writes the rules into the OpenAPI document: `x-access` on every operation, and the
permissions of a granted one as the scopes of its bearer scheme. `permissions_schema` turns
`AccessTable::permissions` and the permissions of your MCP tools into the content of a committed
`permissions.json`, so a test shows a new permission or a changed default to the reviewer.

The table knows nothing about rows, so every query still names the owner. A handler reads the caller
with `Extension<Caller>` and asks `caller.may(NOTES_READ)` where the answer depends on the request.
`Caller::with_user_permissions` limits a caller to the role of its user. Put the result into the
request extensions before `enforce_access` runs.

The verifier decides what is a session:

| Verifier | A session is a token |
|---|---|
| `OidcVerifier`, for example Keycloak | whose `azp` is in `OidcConfig::with_first_party_clients` |
| `ClerkVerifier`, web and native | with a `sid` claim |
| `WorkOsVerifier` | with a `sid` claim |
| `ClerkOAuthVerifier`, `ClerkMcpVerifier`, `ApiTokenVerifier` | never |
| your own `IdentityVerifier` | whose principal you mark with `Principal::with_session` |

A token with an `act` claim comes from somebody who acts for the user, for example support staff, and
is never a session. The list of first-party clients is empty by default, so name your web app, your
mobile app and the client of the browser session. Never name a client that an AI assistant uses.

Code that builds a new `Principal` from a verified one, for example with another subject, has to carry this over.
`Principal::new` is an agent without scopes. Call `with_session` only when the verified principal `is_session`.

## Connected OAuth clients

An OAuth token says what a client asked for, and a user cannot take that back before the token
expires. `baukit_auth::client_grant` stores one grant for each client of an account, for example an
AI assistant. `ClientGrantService::caller` reads the row on every request and keeps no copy in memory,
so a revoke refuses the next request.

```rust
use std::sync::Arc;

use baukit_auth::{
    Principal,
    access::Permission,
    client_grant::{ClientGrantError, ClientGrantService, ClientGrantStore},
};
use uuid::Uuid;

const DEFAULTS: &[Permission] = &[Permission::new("notes:read")];

# async fn example(
#     store: Arc<impl ClientGrantStore>,
#     owner_id: Uuid,
#     principal: &Principal,
# ) -> Result<(), Box<dyn std::error::Error>> {
let grants = ClientGrantService::new(store, DEFAULTS)?;

match grants.caller(owner_id, principal).await {
    Ok(caller) => assert!(!caller.may(Permission::new("notes:write"))),
    Err(ClientGrantError::Revoked | ClientGrantError::Expired) => {}
    Err(error) => return Err(error.into()),
}
# Ok(())
# }
```

- The first request of a client stores a grant for 90 days. It has the default permissions of the
  product that the token also carries. A default must be a `read` permission, or
  `ClientGrantService::new` fails. Leave health, finance and journal data out of the defaults.
- A client may do what the user may do, the grant allows and the token carries, all three. A wider
  token does not widen the grant.
- `change` sets the label, the permissions and an expiry of at most 365 days. `revoke` ends the grant.
  Call these and `reconnect` only for the user's own session.
- A revoked or expired grant keeps the client out, also when it signs in again. `reconnect` gives it a
  new grant with a new id and the default permissions. The old id never works again.
- `with_own_clients(["shop-extension"], &[NOTES_READ, NOTES_WRITE])` names clients that the product
  ships and that are no session, such as a browser extension, a command-line tool with the device flow
  or a hub that signs in to the products it connects. Their grant starts with these permissions, cut
  to the scopes of the token. Call it once per list, so a public browser extension does not start with
  the permissions of a hub. Without it they can only read until the user allows more. The user can
  limit and revoke them like any other client. Never put them into `with_first_party_clients`, which
  gives every right of the user, also to delete the account.
- A token without an issuer or a client id is refused. Name the claim that holds the client with
  `PrincipalClaimMapping`.
- When the store fails, `caller` returns `ClientGrantError::Storage`. Refuse the request.

A session and an API token pass through without a stored grant.

`PostgresClientGrantStore` needs the `sqlx-postgres` feature and the table `client_grants`. Copy
`POSTGRES_CLIENT_GRANTS_MIGRATION_SQL` (`migrations/0007_baukit_auth_client_grants.sql`) into the
product's own migrations and add the owner key:

```sql
ALTER TABLE client_grants
    ADD CONSTRAINT client_grants_owner_fk
    FOREIGN KEY (owner_id) REFERENCES users (id) ON DELETE CASCADE NOT VALID;
ALTER TABLE client_grants VALIDATE CONSTRAINT client_grants_owner_fk;
```

The store also needs the columns of [the daily write limit](#daily-write-limit) and of
[the actions that ask first](#ask-the-user-first).

`erase_owner_client_grants` deletes the grants of one account when the owner row stays. Never purge a
revoked or expired grant that has no `replaced_at`. Without its row the client counts as new and gets
the default permissions again.

`with_audit_events` records a `client_grant_changed` entry for each created, changed, revoked and
reconnected grant, in the transaction of the change. If the entry cannot be written, the change does not
stay. The first request of a client then fails too. Entries name the account by its owner id. Set
`with_audit_account` when that is not the authentication subject, as for API tokens:

```rust,ignore
let store = PostgresClientGrantStore::new(pool.clone())
    .with_audit_events(PostgresAuditEvents::new(pool, tenant))
    .with_audit_account(accounts);
```

### Check the grant on every request

`check_client_grant` puts the `Caller` with its stored grant into the request extensions, before
`enforce_access` decides. Give it a `GrantOwner`, which finds the account of a principal in the
product's own table, and the address of the settings page:

```rust
use std::sync::Arc;

use axum::{Router, middleware::from_fn_with_state};
use baukit_auth::{
    AuthState, IdentityVerifier, Principal,
    access::{AccessTable, enforce_access},
    client_grant::{
        ClientGrantService, ClientGrantStore, GrantCheck, GrantOwner, GrantOwnerError, ManageUrl,
        ManageUrlError, check_client_grant,
    },
    establish_principal,
};
use uuid::Uuid;

struct Users;

impl GrantOwner for Users {
    async fn owner_of(&self, principal: &Principal) -> Result<Option<Uuid>, GrantOwnerError> {
        // SELECT id FROM users WHERE issuer = $1 AND subject = $2
        # let _ = principal;
        # Ok(None)
    }
}

fn protect<V: IdentityVerifier>(
    routes: Router,
    auth: AuthState<V>,
    table: AccessTable,
    grants: ClientGrantService<impl ClientGrantStore>,
) -> Result<Router, ManageUrlError> {
    let settings = ManageUrl::new("https://app.example/settings/agents")?;
    let check = GrantCheck::new(grants, Arc::new(Users), settings);
    Ok(routes
        .route_layer(from_fn_with_state(table, enforce_access))
        .route_layer(from_fn_with_state(check, check_client_grant))
        .layer(from_fn_with_state(auth, establish_principal)))
}
```

| Case | Answer |
|---|---|
| The grant is revoked or expired, or the token names no client | 403 `grant_required` on every route |
| The grant lacks a permission of the route | 403 `grant_required` with the permission in `missing` |
| Only the token lacks the permission, or the route is for sessions | 403 `permission_denied` |
| The product has no account for the principal, or erased it while the grant was read | 401 `unauthenticated` with the challenge `invalid_token`, as for a dead token. It does not say that an account was erased |
| The account or the grant cannot be read | 503 `unavailable` with `Retry-After` |

```json
{
  "error": {
    "code": "grant_required",
    "message": "This connection may not use notes:delete.",
    "details": { "missing": ["notes:delete"], "manageUrl": "https://app.example/settings/agents" }
  }
}
```

`grant_required` has no `WWW-Authenticate` header, because a new sign-in does not change the grant.
The layer replaces a `Caller` from an outer layer. A layer that narrows the caller with
`with_user_permissions` goes between `check_client_grant` and `enforce_access`. `/mcp` uses the same
`GrantCheck` through `baukit_mcp::ClientGrantPolicy`.

### Check again before a write commits

A request that passed the door can wait for a lock or for another service, and the user can revoke the
client in the meantime. `Caller::recheck` reads the row again inside the transaction and holds it with
`FOR SHARE`. A revoke, a removed permission, the expiry or a reconnect since then makes it fail, and
dropping the transaction rolls the write back:

```rust,no_run
# #[cfg(feature = "sqlx-postgres")]
# mod example {
use baukit_auth::{access::{Caller, Permission}, client_grant::RecheckError};
use baukit_core::clock::SystemClock;
use sqlx::PgPool;
use uuid::Uuid;

const NOTES_DELETE: Permission = Permission::new("notes:delete");

async fn delete_note(
    pool: &PgPool,
    caller: &Caller,
    owner_id: Uuid,
    note_id: Uuid,
) -> Result<(), RecheckError> {
    let mut transaction = pool.begin().await?;
    sqlx::query("DELETE FROM notes WHERE owner_id = $1 AND id = $2")
        .bind(owner_id)
        .bind(note_id)
        .execute(&mut *transaction)
        .await?;
    caller
        .recheck(&mut transaction, owner_id, &[NOTES_DELETE], &SystemClock)
        .await?;
    Ok(transaction.commit().await?)
}
# }
```

- With a security feed, begin the transaction with `TransactionalAuditEvents::begin` or
  `begin_fenced_write` instead of `pool.begin()`. See the README of `baukit-erasure`.
- Call it after the product's own statements and before the transaction records an audit entry, then
  commit. A revoke locks the grant first and the audit chain second, so the other order can deadlock.
- A revoke waits until the transaction ends, so keep that time short, and never call another service
  while you hold the row.
- It covers API tokens too, for their revoke and their expiry. A session passes without a query.
- It reads the tokens from `api_tokens`. A product with its own token table reads the row itself, with
  `FOR SHARE` and the owner or tenant in the `WHERE` clause, and passes it as `OwnTokenRow` to
  `Caller::recheck_own_token`, or to `recheck_own_token` in a job. The docs of the method have the
  code.
- An account erasure takes its locks in the order of the writes, or the two can deadlock:
  1. `erase_owner_pending_actions`, then the row that the product's writes lock first, such as the
     sync counter of the owner, with `SELECT ... FOR UPDATE`
  2. the product's own rows
  3. `erase_owner_client_grants` and `erase_owner_api_tokens`
  4. `erase_owner_spend_holds`, then `erase_owner_credential_usage`
  5. the audit entries and the row that the foreign keys of grants, tokens and counts point at

  When the writes lock the row of step 5 first, the erasure does too. An insert into a table with a
  foreign key to that row locks it, and so does the first counted write of a day. A reconnect holds its
  grant and then waits for that row, so each change of a grant then has to run in the security feed of
  `baukit-erasure`, whose store takes the subject lock of the erasure before its first row. Without
  such a scope, keep the row in step 5. A counted write then holds its credential and waits for the row.
  A cascade from the owner row does not keep that order, so delete the product's rows first.
- `RecheckError` is an answer: 403 `grant_required`, 401 for an API token that ended, 403
  `permission_denied` or `selection_unsupported`, 404 for an object that is not chosen, 409
  `operation_id_reused` (`RecheckError::OperationReused`), 429 `grant_limit_reached`, or 503 when
  the row cannot be read.
- `Principal::with_subject` gives a verified principal another subject while keeping its credential.
- A job stores the account id, `Caller::via` and `Caller::needed` in its payload and calls
  `recheck_started_job` in the transaction that does its work. `needed` has the permissions of the matched
  access rule or MCP tool. A job without that list is checked against the permissions that the job kind
  declares. It also takes the containers that the job touches, see
  [chosen objects](#limit-a-credential-to-chosen-objects). End the job as cancelled when that fails with anything but `RecheckError::Database` and
  `RecheckError::LimitReached`. After `LimitReached`, run the job again from `resets_at`.
- For a mail or a call to another service, check in the transaction that claims the send. A revoke
  stops new actions at once. It does not undo what was sent.

### Ask the user first

The user can let an agent delete, send or spend and still approve each time. `ask_first` on a
`ClientGrant` and an `ApiToken` names those permissions. The agent's request is then stored as a
pending action, and the user approves or rejects it in the app.

1. Mark the permission with `Permission::askable`. Only the actions `delete`, `send` and `spend` can
   carry the mark.
2. Give each route that needs it the rule `Access::AsksFirst` and let the handler store the question.
   Every other route refuses such an agent with 403 `must_ask_first`. `assert_access_table` of
   `baukit-test` fails for such a route whose handler does not ask.
3. Pass the permissions to `ClientGrantService::with_ask_first` and `ApiTokenService::with_ask_first`.
4. Write an `ActionRunner`, which runs an approved action, and build a `PostgresPendingActionStore`
   with it. Its docs have an example.
5. Add routes for the list, the approval and the rejection, all with `Access::SessionOnly`. Pass the
   `Caller` of the request to the store. It refuses everything but a session, and it refuses an approval
   of a user who may not do the action themselves.

```rust
use axum::response::{IntoResponse, Response};
use baukit_auth::{
    access::{Caller, Permission},
    pending_action::{ApprovalRequired, NewPendingAction, PendingActionError, PendingActionStore},
};
use serde_json::json;
use uuid::Uuid;

const NOTES_DELETE: Permission = Permission::new("notes:delete").askable();

/// `version` is the version of the note that the account has now. Answer 404 before when it has none.
async fn ask_to_delete(
    actions: &impl PendingActionStore,
    caller: &Caller,
    owner_id: Uuid,
    note_id: Uuid,
    version: i64,
) -> Result<Option<Response>, PendingActionError> {
    if !caller.asks_first(NOTES_DELETE) {
        return Ok(None);
    }
    let payload = json!({ "noteId": note_id, "version": version });
    let question =
        NewPendingAction::new(owner_id, caller, "note.delete", &[NOTES_DELETE], payload)?
            .about(&note_id.to_string());
    let action = actions.ask(question).await?;
    Ok(Some(ApprovalRequired::new(&action, caller).into_response()))
}
```

The agent gets 202 with the code `approval_required`, the id of the action and the address of the
settings page. The same question again gives the same action. A question about the same object with
another payload, such as a newer version, cancels the older one of that credential when both name the
object with `about`. An MCP tool returns the `ApprovalRequired` as its error.

| Case | Answer |
|---|---|
| The user rejected the same question in the last 24 hours | 409 `action_rejected`. The agent should stop |
| The credential has 20 open actions | 429 `too_many_pending_actions` |
| Another device decided first, or the action expired after 24 hours | 409 `action_decided` with the state |
| The object changed since the question | 409 `action_outdated`. Nothing runs |
| The credential reached its daily limit | 429 `grant_limit_reached`. The action still waits |
| The approving user no longer has the permission | 403 `permission_denied`. The action still waits |
| The user revoked the credential | 409 `action_decided` with `cancelled`. A reconnect does not bring the action back |
| The account has no such action | 404 |

- A connected client starts with "ask me first" on each askable permission that the user allows. An API
  token starts without it, because a script has nobody waiting. `ASK_FIRST_DEFAULTS` holds both.
  Existing credentials and the grants of `with_own_clients` start without it.
- `Caller::recheck` refuses a write of an agent that has to ask with `must_ask_first`, also when the
  user set that after the request passed the door.
- `ask_first` needs the tables of this crate. An approval reads the credential again, so an API token has
  to have its row in `api_tokens`. `ApiTokenVerifier` marks its principals so. For a token that another
  verifier read from that table, use `Principal::from_stored_api_token`. A token from a table of the
  product comes with `Principal::from_api_token`. It cannot ask, and `NewPendingAction::new` refuses it
  with `OwnTokenTable`. `recheck_own_token` in a job does not look at `ask_first` at all.
- `ActionRunner::record_in` and `record_rejection_in` write the entry of the answer into the feed of the
  account. Store the id of the action and the answer, such as `ActivityDecision::Approved` in
  `baukit-audit`. A rejection has no payload any more, so name only the agent, the kind and the id.
- A spend calls `Caller::reserve_spend` last in `run_in`, with the id of the action as the operation ID,
  and returns `ActionRun::Refused` with its error. The reservation does not ask again and stays inside the
  daily spend limit. The approval counts one write.
- A mail or a call to another service does not belong into `run_in`. Enqueue a job there with the id of
  the action as its key. In the job, first call `claim_approved_send`. It commits the claim and hands out a
  `SendClaim` once per action. Then call `recheck_approved_send` with the claim right before the send.
  When it or the provider refuses, pass the claim to `record_refused_send`, so the app can show
  "not sent".
- A retry gets no claim, because the worker before it may have sent. End the job then, and record nothing.
  A worker that dies between the claim and the send loses that send. If the provider drops a repeated
  idempotency key, send the id of the action as that key. Then a retry may go on with
  `repeat_approved_send`.
- The export of the account uses `export_for_owner`. It returns every stored action with its payload, also
  those that the list hides.
- The payload goes when the user decides. Text in it that the agent wrote is a quote. Show it as such,
  and describe the action from the product's own data.
- Call `erase_owner_pending_actions` first in an erasure, because an approval locks its action first.

Copy `POSTGRES_PENDING_ACTIONS_MIGRATION_SQL` (`migrations/0009_baukit_auth_pending_actions.sql`)
after the other migrations of this crate and add the owner key:

```sql
ALTER TABLE pending_actions
    ADD CONSTRAINT pending_actions_owner_fk
    FOREIGN KEY (owner_id) REFERENCES users (id) ON DELETE CASCADE NOT VALID;
ALTER TABLE pending_actions VALIDATE CONSTRAINT pending_actions_owner_fk;
```

`purges` calls `purge_pending_actions`, which cancels an expired action, drops its payload, and deletes a decided one after 30 days.

### Limit a credential to chosen objects

The user can say "this agent may see only this notebook". `resources` on a `ClientGrant` and an `ApiToken`
holds the ids of the chosen objects by type. `{}` is no limit, and a product that marks no permission
never stores one.

1. Name the container in the permission: `Permission::new("notes:write").within("notebook")`. Pass these
   permissions to `ClientGrantService::with_chosen_objects` and `ApiTokenService::with_chosen_objects`.
2. Implement `SelectableObjects` over the containers of the account. `CheckedObjects::check` asks it
   whether the account owns what the user chose. Then set the choice with `NewApiToken::with_resources` or
   `ClientGrantChange::resources`.
3. Mark a route with `Access::selects` once **every** query behind it takes the selection. Every other route
   answers 403 `selection_unsupported` to a limited credential. Leave sync, exports, statistics and bulk
   routes unmarked.
4. End its writes with `Caller::recheck_objects`. A job passes the containers that it touches to
   `recheck_started_job`.

```rust
use axum::http::Method;
use baukit_auth::access::{Access, Caller, Permission, Route};

const NOTES_READ: Permission = Permission::new("notes:read").within("notebook");

const ROUTES: &[Route] = &[(
    Method::GET,
    "/v1/notes",
    Access::Granted(&[NOTES_READ]).selects(),
)];

const LIST: &str = "SELECT id, title FROM notes
    WHERE owner_id = $1 AND ($2::uuid[] IS NULL OR notebook_id = ANY($2))
    ORDER BY id DESC LIMIT 50";

fn second_parameter(caller: &Caller) -> Option<&[uuid::Uuid]> {
    caller.selection(NOTES_READ).as_sql()
}
```

- Filter in SQL. A filter after the `LIMIT`, or a total without it, tells how many hidden notes there are.
- An object outside the selection is the same 404 as a missing one. Load it with the filter in the `WHERE`
  clause, so both take the same way through the code. A list with nothing allowed is empty, not an error.
- The user chooses the container of a new object, never the object itself. A limited credential cannot create
  an object without a container.
- `recheck_objects` takes the containers that the write touched, both of them for a move. It compares them with
  the locked row, so a selection that the user made smaller during the request stops the write with
  `RecheckError::OutsideSelection`. Answer it like a missing object.
- `recheck`, `recheck_credential` and `reserve_spend` name no object. They refuse a limited credential with
  `RecheckError::SelectionUnsupported`. So does `recheck_started_job` when `touched` leaves out a permission that
  the start needed.
- An action that waits for the user keeps no selection. `ActionRunner::touched` names its containers, and the
  approval compares them with the selection of that moment. Without that method nobody can approve an action
  of a limited credential. `recheck_approved_send` takes the containers too.
- One type holds at most 100 objects. With a chosen type, the permissions of other types and those without a type
  are closed. A change that leaves a type without any permission fails with `invalid_resources`.
- A deleted object may stay in the choice and matches nothing.
- **Write the column only as a whole.** A JSON operator that removes the last type leaves `{}`, which is no limit.
  A stored value that cannot be read ends the credential.

Copy `POSTGRES_CHOSEN_OBJECTS_MIGRATION_SQL` (`migrations/0010_baukit_auth_chosen_objects.sql`) after the
migrations of the tokens and grants.

### Daily write limit

`write_limit_per_day` on a `ClientGrant` and an `ApiToken` limits how many writes the credential makes
on one day in UTC. `None` is no limit, and new credentials have none. Set it with
`NewApiToken::with_write_limit_per_day` or with `ClientGrantChange`, only for the user's own session.
There `LimitChange::Keep` leaves the stored limit, so an app that does not know the field takes no
limit away. A reconnect keeps the
limit and starts again at zero writes.

Both limits of a credential need the tables of this crate, `client_grants` and `api_tokens`. A
product that keeps API tokens in a table of its own has neither limit for them.

`Caller::recheck` and `recheck_credential` count one write when `needed` has an action other than
`read`, in the transaction of the write. A rollback takes the count back. **A write that never calls
them is not counted and has no limit.** One transaction that calls them twice counts two writes. A
session is never counted.

At the limit the write gets 429 with the code `grant_limit_reached`:

```json
{
  "error": {
    "code": "grant_limit_reached",
    "message": "The daily limit of 20 writes is reached. The next write is possible at 2027-01-01T00:00:00Z.",
    "details": {
      "limit": 20,
      "resetsAt": "2027-01-01T00:00:00Z",
      "manageUrl": "https://app.example/settings/agents"
    }
  }
}
```

The answer has no `Retry-After` header, so a client that waits and repeats on its own does not try
again. Reads go on. The rate limiter answers another code.

On PostgreSQL, copy `POSTGRES_CREDENTIAL_LIMITS_MIGRATION_SQL`
(`migrations/0008_baukit_auth_credential_limits.sql`) after the migrations of the tokens and the
grants, and add the owner key:

```sql
ALTER TABLE credential_usage
    ADD CONSTRAINT credential_usage_owner_fk
    FOREIGN KEY (owner_id) REFERENCES users (id) ON DELETE CASCADE NOT VALID;
ALTER TABLE credential_usage VALIDATE CONSTRAINT credential_usage_owner_fk;
```

Add the same key to `spend_holds`.

`erase_owner_credential_usage` deletes the counts of one account when the owner row stays. `purges`
calls `purge_credential_usage` to delete a count 30 days after its day.

### Daily spending limit

`spend_limit_per_day` limits what the credential spends on one day in UTC, in credits or another unit of the
product. `None` is no limit. Set it like the write limit.

Call `Caller::reserve_spend` instead of `Caller::recheck` in the transaction that writes the operation. It checks
the permissions, counts one write and adds the units under the limit. **A spend that never calls it has no limit.**

- `Spend::operation_id` is the product's ID of the operation, the same in every retry. A repeat answers
  `SpendHold::Repeated` and counts nothing. The ID of another spend or of a returned one gets 409
  `operation_id_reused`.
- Above the limit the call answers `grant_limit_reached` like a write. Roll the transaction back.
- `return_spend` gives the units back to the day on which they were counted, at most once. Call it when the
  operation spends nothing in the end.
- Count the units that you reserve, not the ones that you settle.

The reservation at the credit service is a call to another server, so it comes after the commit. The
[platform guide](../../../docs/platform/platform-receiver.md#a-daily-spending-limit) has the order and what a crash
leaves behind.

`erase_owner_spend_holds` deletes the holds of one account. Call it before `erase_owner_credential_usage`, because a
spend locks its hold before the count. `purges` calls `purge_spend_holds` to delete a hold 30 days after its day.

The model [GrantRevoke](../../../models/GrantRevoke/README.md) covers the order of a check, a write, a
job, a revoke and a reconnect.

## Personal access tokens

Interactive OIDC login does not work for a CLI, a cron job, or an MCP server calling the same API.
Those callers need a credential the user creates once and can revoke later.

`ApiTokenService` issues one as a marker plus 32 base62 characters, stores only its SHA-256 digest,
and verifies presented tokens in constant time against that digest.

Products that keep tokens in their own tables can use `ApiTokenFormat::generate_secret()`
without an `ApiTokenStore`. It returns a `GeneratedApiToken` with the secret, its hash, and
display prefix. Show the secret once, store only `secret_hash()` and optionally
`display_prefix()`, and look up credentials by `hash_api_token(presented)` as
`ApiTokenVerifier` does. Debug output redacts the secret and hash. Dropping the value
zeroizes the secret; `into_secret()` transfers the `String` to the caller.

```rust
use baukit_auth::{ApiTokenFormat, hash_api_token};

# fn example() -> Result<(), Box<dyn std::error::Error>> {
let generated = ApiTokenFormat::new("acme_")?.generate_secret()?;
let secret_hash = generated.secret_hash().to_vec();
let display_prefix = generated.display_prefix().to_owned();
let secret = generated.into_secret();
assert_eq!(hash_api_token(&secret), secret_hash);
assert!(secret.starts_with(&display_prefix));
# Ok(())
# }
```

```rust
use std::sync::Arc;

use baukit_auth::{
    ApiTokenFormat, ApiTokenService, ApiTokenStore, ApiTokenVerifier, AuthState,
    IdentityVerifier, NewApiToken,
};
use jiff::{SignedDuration, Timestamp};
use uuid::Uuid;

# async fn example(
#     store: Arc<impl ApiTokenStore>,
#     oidc: impl IdentityVerifier,
#     owner_id: Uuid,
# ) -> Result<(), Box<dyn std::error::Error>> {
let tokens = ApiTokenService::with_format(store, ApiTokenFormat::new("acme_")?);

// Return the secret in the creation response; it cannot be recovered later.
let expires_at = Timestamp::now() + SignedDuration::from_hours(90 * 24);
let request = NewApiToken::new("CI deploy", ["builds:write"], expires_at);
let issued = tokens.issue(owner_id, request).await?;
assert!(issued.secret.starts_with("acme_"));

let _auth = AuthState::new(ApiTokenVerifier::new(tokens, oidc));
# Ok(())
# }
```

Three decisions worth naming. Only the digest is stored, so a database dump does not hand over working
credentials and the secret genuinely cannot be shown again. Comparison is constant-time, because a
byte-by-byte compare that returns early leaks the prefix to anyone willing to measure. And the marker
prefix makes a leaked token greppable in logs and scannable in a repository, which is why GitHub's
secret scanning works at all.

`ApiTokenVerifier` wraps the OIDC verifier so one bearer header serves both credential kinds and
handlers stay unaware of which one arrived. Verified token metadata is available through
`Principal::api_token`.

Every token carries 1 to 64 permissions, each `<resource>:<action>` as described under
[permissions](#permissions). Anything else fails with `ApiTokenError::InvalidGrants` before the store
is called. `Principal::grants` returns them after verification, and `None` for OIDC and internal
principals. `Principal::scopes()` remains empty for API-token principals.

Every token expires, at most `MAX_API_TOKEN_LIFETIME` (365 days) after its creation. A later or past
expiry fails with `ApiTokenError::InvalidExpiry`. Offer 90 days as the default in your form.

For a remote MCP endpoint, pass an `Arc<ApiTokenVerifier>` wrapping the product's
MCP-bound OIDC verifier to `baukit_mcp::router`. MCP's `Principal::from` uses
`Principal::grants()` as effective scopes for API tokens, so issue grants matching
the registered MCP scopes. MCP policies can narrow those scopes with
`with_scopes` but cannot add scopes. The router verifies each request, and
`ApiTokenVerifier` checks revocation and expiry against the current store each
time. A custom verifier must also check the current token state before calling
`Principal::from_api_token`; that constructor does not verify or revalidate a token.
Keycloak introspection rejects PATs, so a policy accepting both kinds must branch
before introspection and apply account checks to both. See the
[MCP authentication guide](../../../docs/guide/mcp.md#personal-access-tokens)
for wiring and subject mapping.

```rust
use baukit_auth::{ApiTokenService, NewApiToken, Principal};
use jiff::{SignedDuration, Timestamp};
use uuid::Uuid;

# async fn example(tokens: ApiTokenService<impl baukit_auth::ApiTokenStore>, owner_id: Uuid) -> Result<(), Box<dyn std::error::Error>> {
let expires_at = Timestamp::now() + SignedDuration::from_hours(90 * 24);
let request = NewApiToken::new("Nightly export", ["records:read"], expires_at);
let issued = tokens.issue(owner_id, request).await?;
# let _ = issued;
# Ok(())
# }
fn can_read(principal: &Principal) -> bool {
    principal.grants().is_some_and(|grants| grants.contains("records:read"))
}
```

Storage sits behind the `ApiTokenStore` port. An adapter must write a record's grants in the same
write as its digest, so a token never exists without them.

An API token name may contain at most `MAX_API_TOKEN_NAME_LENGTH` characters
after trimming. `ApiTokenService` validates the name, grants, and expiry before
generating a secret.

## Verification outages

`ApiTokenVerifier` returns `VerificationError::Unavailable` if lookup or the
last-use update fails because the store is down. A marked API token never falls
through to the OIDC verifier, including during an outage. Unknown, revoked, and
expired tokens still fail authentication.

The Axum extractor and `establish_principal` return HTTP 503 with error code
`unavailable` and `Retry-After: 5` for temporary infrastructure failures. They omit
`WWW-Authenticate`, so clients can retry without replacing their credentials.
Infrastructure failures are logged separately from authentication failures,
without token material or private store diagnostics. OIDC discovery and JWKS
timeouts, connection and body-read failures, and 408, 429, or 5xx responses also
get this response through `VerificationError::is_unavailable()`. Fully received
but invalid provider metadata and JWKS documents, other 4xx responses, and server
configuration errors return HTTP 500 with code `internal` and no `Retry-After`.
`is_misconfigured()` identifies these failures.

The cause of a failed JWKS fetch is logged once per fetch, at warn level. A fetch
that runs past its limit or has too many waiting requests gets one warning too.
The extractor and `baukit-mcp` log every other cause of a 503 or 500, and
`ApiTokenVerifier` logs store failures, at error level at most once per minute
and cause. The single request is logged at debug, so a flood of tokens during an
outage does not flood the logs. Use the 5xx rate for alerts, not the number of
log lines.

Custom verifiers should return `VerificationError::Unavailable` for temporary
database, network, or provider failures. Use `AuthRejection::from(error)` to preserve
this behavior in a product transport. The conversion does not log. Keep one
`VerificationFailureLog` per transport and call `record(&error)` for the log lines
above.
`VerificationError` and `AuthRejection` are non-exhaustive; include a wildcard
arm in downstream matches.

## PostgreSQL token store

The `sqlx-postgres` feature adds `PostgresApiTokenStore`. Copy `POSTGRES_API_TOKENS_MIGRATION_SQL`
(`migrations/0001_baukit_auth_api_tokens.sql`) into the product's own migrations; the crate never
migrates on startup. The migration creates `api_tokens` with a SHA-256 `token_hash`, a display
`token_prefix`, `grants TEXT[]`, and the expiry, last-use, and revocation timestamps. Baukit cannot
name the product's owner table, so the product adds the foreign key itself:

```sql
ALTER TABLE api_tokens
    ADD CONSTRAINT api_tokens_owner_fk
    FOREIGN KEY (owner_id) REFERENCES users (id) ON DELETE CASCADE;
```

Without this key, a token created by a request that ends after the erasure stays in the table.
Without the key, call `insert_api_token` on the connection of a `baukit_erasure::begin_fenced_write`
transaction.

The store also needs the columns of [the daily write limit](#daily-write-limit).

A product that wants the database to reject unknown grants adds its own `CHECK` on `grants`.

```rust,no_run
# #[cfg(feature = "sqlx-postgres")]
# async fn example(pool: sqlx::PgPool) -> Result<(), Box<dyn std::error::Error>> {
use std::{num::NonZeroU32, sync::Arc};

use baukit_auth::{ApiTokenPolicyRejection, ApiTokenService, PostgresApiTokenStore};

let limit = ApiTokenPolicyRejection::new("api_tokens_active_limit")?.with_detail("maximum", 10)?;
let store = PostgresApiTokenStore::new(pool)
    .with_active_token_limit(NonZeroU32::new(10).ok_or("zero limit")?, limit);
let _tokens = ApiTokenService::new(Arc::new(store));
# Ok(())
# }
```

### Record a token in its own transaction

`issue` stores the token first and records it afterwards. `PostgresApiTokenStore::with_audit_events` records
each created and revoked token in the transaction of the change instead. Give the audit log to the store or
to the service, not to both. In a transaction of your own, insert the prepared token
with `insert_api_token` as shown below, then call
`tokens.record_created_in(&mut transaction, subject, &token)` and commit. `subject` is the authentication
subject of the owner.

### Insert in a caller-owned transaction

Use `ApiTokenService::prepare` to validate a request and generate a
`PreparedApiToken` and a `GeneratedApiToken` without writing. The prepared token
has private fields and exposes its record through the read-only `record()` accessor.
`into_record()` transfers the record to a custom store adapter. `prepare_at`
accepts an explicit instant.
With `sqlx-postgres`, `insert_api_token` accepts a `PgExecutor`, including
`&mut *transaction` or `&mut PgConnection`, and requires `&PreparedApiToken`.

Take your owner lock, count active tokens, and insert in that same transaction.
Every creation path for that owner must use the same locking rule. Preparation
and insertion do not run the store's `with_active_token_limit` policy. The
caller owns that check, as well as any grant allowlist or expiry bounds beyond
Baukit's validation. The example uses an owner row lock and a caller-supplied
maximum:

```rust,no_run
# #[cfg(feature = "sqlx-postgres")]
# async fn example(
#     pool: sqlx::PgPool,
#     tokens: baukit_auth::ApiTokenService<baukit_auth::PostgresApiTokenStore>,
#     owner_id: uuid::Uuid,
#     maximum: std::num::NonZeroU32,
# ) -> Result<baukit_auth::IssuedApiToken, Box<dyn std::error::Error>> {
use baukit_auth::{IssuedApiToken, NewApiToken, insert_api_token};

let mut transaction = pool.begin().await?;
let owner: Option<uuid::Uuid> = sqlx::query_scalar("SELECT id FROM users WHERE id = $1 FOR UPDATE")
    .bind(owner_id)
    .fetch_optional(&mut *transaction)
    .await?;
if owner.is_none() {
    return Err("owner not found".into());
}
let expires_at = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(90 * 24);
let (prepared, generated) = tokens.prepare(
    owner_id,
    NewApiToken::new("Nightly export", ["records:read"], expires_at),
)?;
let active: i64 = sqlx::query_scalar(
    "SELECT count(*) FROM api_tokens WHERE owner_id = $1
     AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $2)",
)
.bind(owner_id)
.bind(jiff_sqlx::Timestamp::from(prepared.record().created_at))
.fetch_one(&mut *transaction)
.await?;
if active >= i64::from(maximum.get()) {
    return Err("active token limit reached".into());
}
let token = insert_api_token(&mut *transaction, &prepared).await?;
transaction.commit().await?;
Ok(IssuedApiToken { token, secret: generated.into_secret() })
# }
```

Return the secret only after commit succeeds. On an error, dropping
`GeneratedApiToken` zeroizes the secret. A rollback removes the token and its
grants along with the caller's other writes.

The store keeps four promises:

- Grants go into the same `INSERT` as the digest. A grant that fails a product `CHECK` leaves no token
  behind.
- With `with_active_token_limit`, the count and the insert run in one transaction under a per-owner
  advisory lock. Concurrent issues cannot overshoot, and tokens that are revoked or expired at the new
  token's `created_at` do not count. Over the limit, `create` returns the configured rejection and
  writes nothing.
- `touch_last_used` only moves `last_used_at` forward, so concurrent requests keep the latest instant.
- `revoke` matches the owner and an unrevoked row, so revoking someone else's token looks like a
  missing one.

`erase_owner_api_tokens` deletes one owner's tokens inside the product's erasure transaction when no
cascading foreign key does it. `purge_inactive_api_tokens` deletes one batch of tokens revoked or
expired before a cutoff and skips rows another writer holds; call it until it returns less than the
batch size.

Every store operation returns `ApiTokenStoreError`. Use `ApiTokenStoreError::internal(error)` for SQL,
network, and provider failures. It keeps the error as its `source()`, but `ApiTokenError::Storage`
displays only `"API token storage failed"`. A log line about it names the SQLSTATE, the table and the
constraint of a database error and no value of a row. Pass the error itself. A string made from it
has lost the SQLSTATE and may hold such a value.

A product policy can return structured public data without putting arbitrary text in an API response:

```rust
use baukit_auth::{ApiTokenPolicyRejection, ApiTokenStoreError};

let rejection = ApiTokenPolicyRejection::new("api_tokens_active_limit_exceeded")?
    .with_detail("maximum", 10)?;
let store_error = ApiTokenStoreError::PolicyRejected(rejection);
# Ok::<(), Box<dyn std::error::Error>>(())
```

Policy codes are snake_case identifiers and detail names are camelCase identifiers, such as
`activeCount`, each of at most 64 ASCII characters. Detail names become error `details` keys, so
they follow the wire naming rule. Each rejection contains at most eight `u32` details. `ApiTokenService` returns these as
`ApiTokenError::PolicyRejected`; all other adapter failures become `ApiTokenError::Storage`.

## Migrating store adapters

This release changes every `ApiTokenStore` result error from `String` to `ApiTokenStoreError`.
Replace `map_err(|error| error.to_string())` with `map_err(ApiTokenStoreError::internal)`. Replace
encoded policy strings such as `limit_exceeded:api_tokens_active:10` with an
`ApiTokenPolicyRejection` code and numeric details. API code should match
`ApiTokenError::PolicyRejected`, then read `code()` and `detail()` instead of parsing a storage error
string. Existing malformed, unknown, hash-mismatched, revoked, and expired credential results do not
change.

## Migrating principal-caching middleware

Replace product middleware that calls `Principal::from_request_parts` with
`middleware::from_fn_with_state(auth, establish_principal)`. Keep the `Principal` extractor on
protected handlers. It now reads the principal established by the middleware and does not verify the
credential again. Requests without a credential still reach anonymous routes. Requests with a bad
credential now stop at the authentication middleware, before an inner anonymous rate-limit bucket.

## Scope

The crate verifies credentials and checks the [permissions](#permissions) of a caller against the
table of the product. Roles and ownership checks belong to the product, which is the only place that
knows what its resources are. The only storage it ships is the
optional PostgreSQL stores for tokens, client grants and browser sessions, and it runs no migrations.
`baukit-test` ships an `InMemoryApiTokenStore`, an `InMemoryClientGrantStore` and a `MockOidcServer` so services can test the whole path without a live
provider.

## Browser sessions

The `browser-session` feature adds `baukit_auth::browser_session`, the
backend-for-frontend from
[ADR 0006](../../../docs/adr/0006-browser-token-handling.md). The browser never
holds a refresh token. It runs the authorization code flow with PKCE, posts the
code and verifier to the backend, and keeps only the short-lived access token
in memory. Setup in a generated backend is in the
[auth guide](../../../docs/guide/auth.md).

`router(state)` builds four routes under `BROWSER_SESSION_PATH_PREFIX`
(`/auth/session`):

| Route | Does |
|---|---|
| `POST /auth/session/return` | Keeps the page `route`, whose address holds a one-time code, for the tab with `returnKey` in an encrypted cookie for 30 minutes. It needs no session. An exchange with the same `returnKey` answers it as `returnRoute`. |
| `POST /auth/session/exchange` | Redeems `code`, `codeVerifier` and `redirectUri` at the IdP, stores the session and sets the cookie. |
| `POST /auth/session/refresh` | Rotates the cookie and returns a new access token. A `401` leaves the cookie as it is, because a sign-in in another tab may have replaced it by the time the answer arrives. |
| `POST /auth/session/logout` | Deletes the family, revokes the refresh token at the IdP, clears the cookie, and returns `endSessionUrl` when the IdP has one, or `204` otherwise. A replaced cookie that a refresh would treat as reuse revokes the family and answers `204`. |

Exchange and refresh answer `accessToken`, `expiresAt`, `expiresIn` and
`subject`. Every request must carry `X-Baukit-Session: 1`
(`BROWSER_SESSION_HEADER`) and an `Origin` from the CORS allowlist, or it gets
`403`. Every response carries `Cache-Control: no-store`.

The cookie value is `<session id>.<secret>`, sent as
`<name>=...; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=...`. The name
gets the `__Host-` prefix, so `BrowserSessionConfig::new(.., "orders-session", ..)`
sends `__Host-orders-session`. `with_insecure_local_cookie(true)` drops the
prefix and `Secure`, and startup fails unless every allowed origin and the
public API origin are `http://localhost` or `http://127.0.0.1`. Sessions idle
out after 30 days and end after 90 days by default. Change that with
`with_idle_timeout` and `with_absolute_timeout`.

```rust,no_run
# #[cfg(feature = "browser-session")]
# async fn example(
#     pool: sqlx::PgPool,
#     keys: baukit_credential_vault::managed::ManagedKeys<
#         baukit_credential_vault::managed::PostgresKeyRingStore,
#     >,
#     limiter: impl baukit_auth::browser_session::BrowserSessionRateLimiter,
# ) -> Result<(), Box<dyn std::error::Error>> {
use axum::Router;
use baukit_auth::browser_session::{self, BrowserSessionConfig, BrowserSessionState};
use baukit_http::HttpOptions;

let mut http = HttpOptions::default().with_allowed_origins(["https://app.example.com"])?;
http.allow_credentials = true;
let config = BrowserSessionConfig::new(
    "https://identity.example.com/realms/products",
    "orders-web",
    "orders-session",
    "https://api.example.com",
)?
.with_redirect_uris(["https://app.example.com/auth/callback"]);
let state = BrowserSessionState::discover(config, &http, pool, keys, limiter).await?;
let _app: Router = Router::new().merge(browser_session::router(state));
# Ok(())
# }
```

This is the module example from `src/browser_session/mod.rs`. Build the
`HttpOptions` once, set `allow_credentials = true`, pass `&http` to `discover`
and then `http` itself to `baukit_http::layers`. `discover` checks the value that
it gets, so it fails with `CredentialsDisabled` when a second value was built
without the flag. It also fails when the allowlist is empty. `baukit-ratelimit`'s `browser-session`
feature has `StoreBrowserSessionRateLimiter`, which applies
`AUTH_SESSION_IP_LIMIT` (30 per minute, burst 10, per client IP, all three
routes) and `AUTH_SESSION_ID_LIMIT` (12 per minute, burst 4, per session id,
refresh only).

A refresh holds one connection of `pool` while it waits for the IdP. So at most half of the
pool's `max_connections` refreshes, and at least one, run at the same time in each process,
and the other connections stay free for other requests. Change that with
`with_max_concurrent_refreshes`. `discover` fails unless the limit is below `max_connections`.
A refresh that gets no turn within a second answers `503 unavailable` with `Retry-After: 1` and
keeps the session and its cookie. `@baukit/auth-web` treats that as an outage and does not sign
the user out. A pool with one connection has none to spare, so a slow IdP still blocks it.

A sign-in or sign-out also holds a connection while it waits for a refresh of the same session or
for an erasure of its user. A quarter of the pool's connections, and at least one, may wait like
this. When the refresh limit leaves no room for them, they share its turns. One that gets no turn
within a second answers the same `503`. A pool of two connections has one turn for all of them, so
a single sign-out answers `503` when a refresh of the same session waits longer than a second for
the IdP. With the default refresh limit, sign-ins and sign-outs have a turn of their own from five
connections on. A sign-out that fails keeps its cookie, so the browser can send it again. A sign-in that fails has used its
code, so the user starts again at the IdP.

### Trace validation

With the `trace-validation` feature, `state.with_trace(SessionTrace::from_env("api")?)`
makes the refresh service write `models/BffSessionFamily` trace lines to
`BAUKIT_TRACE_DIR`. Call it before the state is cloned, or it returns
`BrowserSessionError::SharedState`. Without the feature `SessionTrace` is
zero-sized and writes nothing. `models/BffSessionFamily/README.md` lists the
lines and the single-replica limit.

### Store and migrations

Sessions live in PostgreSQL, in `baukit_auth_browser_sessions`. The refresh
token, ID token and grace access token are sealed together with the active key
of a `ManagedKeys` ring from `baukit-credential-vault`. A foreign key keeps each
data key until no row uses it. A row that was rotated or revoked drops its tokens.
Copy the data key migration of `baukit-credential-vault` and then these reference
migrations into the product, in order. Nothing migrates on startup.

| File | Constant |
|---|---|
| `migrations/0002_baukit_auth_browser_sessions.sql` | `POSTGRES_BROWSER_SESSIONS_MIGRATION_SQL` |
| `migrations/0003_baukit_auth_browser_session_record_ids.sql` | `POSTGRES_BROWSER_SESSION_RECORD_IDS_MIGRATION_SQL` |
| `migrations/0004_baukit_auth_browser_session_data_keys.sql` | `POSTGRES_BROWSER_SESSION_DATA_KEYS_MIGRATION_SQL` |
| `migrations/0005_baukit_auth_browser_session_data_keys_validate.sql` | `POSTGRES_BROWSER_SESSION_DATA_KEYS_VALIDATE_MIGRATION_SQL` |
| `migrations/0006_baukit_auth_browser_session_data_key_index.sql` | `POSTGRES_BROWSER_SESSION_DATA_KEY_INDEX_MIGRATION_SQL` |
| `migrations/0011_baukit_auth_erased_sessions.sql` | `POSTGRES_ERASED_SESSIONS_MIGRATION_SQL` |

0004 deletes the sessions that a configured key ring sealed. Their users sign in
again.

Run a `KeyRotation` with `BrowserSessionRows` in every process that serves
sessions. Await `KeyRotation::start` before the router serves a request, because
the store refuses a session while its ring has no key.

`purge_browser_sessions(executor, cutoff, limit)` deletes at most `limit` whole families
that were revoked or expired before `cutoff`. Run it from a daily job. A family with a row
that a request holds stays for a later call and does not count towards `limit`.
`erase_subject_browser_sessions(executor, subject)` deletes every session of one subject,
for "sign out everywhere". `erase_profile_browser_sessions` does the same when the profile is erased,
see [below](#after-a-profile-erasure). Neither revokes the tokens at the IdP. Both wait
for each login of the subject that is being stored and each refresh and sign-out that is
already running, and delete what they stored, so they can take as long as one IdP request.
A refresh that comes later waits for the erasure to commit, finds its session gone and
answers `401`. Pass a `&PgPool`, a `&mut PgConnection` or a `&mut *transaction`. In a
transaction that sqlx opened the erasure is a part of it, and after an error the caller rolls it
back. sqlx does not see a transaction that a caller opened with a `BEGIN` statement, so the
erasure would commit that one. The transaction has to be `READ COMMITTED`. A `REPEATABLE READ` or `SERIALIZABLE` one misses a
login that commits after its snapshot, and fails with SQLSTATE 40001 when a refresh or
sign-out changed a session since. Erase one subject per transaction, because two in one
transaction can deadlock with a login that replaces a session of the one with a session of
the other. Each waiting call holds a connection, so limit how often a user can start one.
On a pool, or on a connection without a transaction, the erasure waits at most 20 seconds for a
lock and then fails with SQLSTATE 55P03. It deleted nothing then, and you can call it again on the
same connection. It fails with an I/O error when the database does not answer for 25 seconds.
Nobody knows then whether it committed, and a `&mut PgConnection` that you passed still has a
statement in flight. Close that connection and call it again on a new one. Inside a product's own transaction the
product's `lock_timeout` and `idle_in_transaction_session_timeout` stay in force, and the crate sets
neither and has no limit of its own.
The wait uses transaction-level advisory locks, so an instance of a release without them
still races during a rolling update.

### After a profile erasure

`erase_profile_browser_sessions` belongs in the transaction that erases the profile. The next refresh of
each browser of the subject then answers `401` with the code `profile_erased` instead of
`session_expired`, so the app there can delete its local data. It answers so again until the browser
signs out, signs in or drops the cookie.

`baukit_auth_erased_sessions` holds what this needs: two random ids, SHA-256 of the random cookie secret
and the earlier one of the idle end and the absolute end of the session. It holds no subject and no profile id. `baukit_auth::purges`
deletes a row after that time. Only a request with the cookie's secret learns of the erasure. A
random or foreign cookie, one that a used newer cookie replaced, and one from before a sign-out get the
same `session_expired` answer as before.

Apply migration 0011 before the new version serves requests. Without the table a refresh with an ended
session fails with `503`.

### Refresh rules

Each refresh rotates the row: it calls the IdP, inserts a successor with a new
cookie secret and marks the old row rotated. The IdP call and the store run in
a spawned task, so a client that disconnects mid-refresh cannot lose the
rotated token. An
IdP `invalid_grant` or an expired session revokes the family. While the key set
is unreachable or lacks the key of the new ID token, the refresh keeps the
previous ID token and logs a warning.

An IdP that detects reuse ends the session when an old refresh token comes back,
and until the commit only one request knows the new one. So the refresh commits
a reservation row before it calls the IdP, and no other request sends the
session's token while that row stands:

- When the commit fails, the refresh tries twice more. The browser waits at most
  7.5 seconds for that and then gets a `503`. The attempt that runs by then
  goes on without the browser, and its result counts.
- After the `503` the refresh goes on in the background, for up to 5 minutes. It
  pauses for a second after each attempt and then waits for its turn. A browser
  that comes back with the old cookie within 5 minutes of the refresh gets the
  stored result.
- One attempt per session runs at a time and holds one connection. It has 30
  seconds, and an attempt that hangs costs its connection: it leaves the pool,
  and the background closes it once PostgreSQL answers. Until then it counts
  against the turns below, so a commit that hangs for ever cannot collect
  connections. With a pool of 10, a process leaves at most 18 behind: two per
  turn, and four of the answers below. A network that drops the connection of the
  answers again and again without a reset leaves one more behind each time.
- An error that another attempt cannot help, such as a violated constraint, ends
  the attempts. The process keeps at most 256 tokens for the background and
  drops the ones above that with an error in the log. The browser still has the
  old cookie then, and the user signs in again if the IdP detects reuse.
- Another refresh of the session waits up to a second for the result and then
  answers `503` with `Retry-After: 1`. The browser keeps its cookie.
- While a process waits to store tokens, a task withdraws the challenges of its
  reservations once a second. In a pool of 5 or more
  it keeps a connection for that, and one round trip to the database is an
  answer. In a smaller one it borrows a connection each time, which takes a
  second round trip. The first answer on a connection takes one more. When
  product queries hold every connection, the task keeps its place in the pool's
  queue until its turn comes. After a second it also asks the pool a second
  time, because the connection it got may be dead.
- A request that waited for a second in vain challenges the reservation, and
  the requests after it look whether the owner answered. A look counts for at
  most 1.6 seconds, however long ago the last one was. So the 10 seconds of a
  challenge pass only while the database answers, and the eighth request at the
  earliest takes over. It sends the old token. If the IdP had rotated by then,
  the user signs in again. If that call did not reach the IdP, the first owner
  gets its reservation back and can still store its token.
- An owner stops answering when its process is gone, when it dropped the token,
  or when it alone cannot reach the database in time. A round trip between them
  may take 450 milliseconds, and none answers at 500. A new connection takes
  four round trips more, and TLS adds its own. So after an outage that closed
  its connections, an owner 150 milliseconds away answers within two seconds.
- `BrowserSessionState::pending_rotations()` returns a handle whose `stored()`
  waits until the running refreshes ended and their tokens are stored. Await it
  on shutdown for as long as the drain allows, at the same time as the
  background tasks and before the pool closes. A task that hangs would use up
  the drain otherwise. A token
  that is not stored when the process ends is lost, and so is one that the
  database does not take for the whole 5 minutes.

A process shares its connection pool like this, and one connection always stays
free if the pool has two or more. While tokens wait, the answers keep one more
if two are free, which a pool of 5 or more has by default. In a smaller pool
they borrow the free one for a second at most, so a query of the product waits
that long for a connection. With a single connection it waits for as long as a
refresh takes, with its IdP call:

| Turns | Share of `max_connections` | Without room for it |
|---|---|---|
| Refreshes | half, or `with_max_concurrent_refreshes` | |
| Attempts in the background | a fifth, at least 1, while one connection stays free | they take the turns of refreshes |
| Sign-ins and sign-outs that wait for a lock | a quarter, at least 1, while two connections stay free | they take the turns of refreshes |

A live owner keeps its session through two outages of any length while requests
wait for it, if the pool has two or more connections. It answers at most 1.3
seconds and one round with the database after that is back, and the challenge
stands two such gaps. An owner more than 100 milliseconds away whose connections
the database closed needs up to twice as long, and the challenge stands one of
those. These cases can still sign a user out:

- a third outage, or a second one for such a far owner
- an owner that alone cannot reach the database in time
- product queries that keep the owner waiting for a connection for more than
  about 8 seconds, or more than the pool's `acquire_timeout` if that is shorter
  (5 seconds by default), because the owner then queues again at the back
- three connections that go silent in the middle of an answer within 15 minutes.
  The instance then borrows no connection for its answers until 15 minutes after
  the first of them, unless PostgreSQL answers on one earlier
- a pool of one connection
- a network that drops several idle connections of the pool without a reset
- a failover to an asynchronous replica that loses the reservation or the token

Connections that the network drops in the middle of a transaction, or while
they wait for the session's lock, block the session for at most 30 seconds. A
single one blocks it for 10, or during the IdP call for the IdP's request
timeout plus 5 seconds (15 by default). With a request timeout above 22 seconds
the most is that timeout plus 8 seconds. PostgreSQL ends these transactions by
limits that the crate sets itself, 10 seconds without a statement and 20 seconds
for a lock. They replace the pool's values until the transaction ends. Requests
of the session wait meanwhile, at most 20 seconds for each lock, and then get
`503`. A request on a dropped connection gets `503` when a statement has no
answer after 25 seconds. The connection then closes within 5 seconds, which
frees its place in the pool. Nobody is signed out by it.

These limits count per statement. When a request waits for a lock and then for an
answer, the sum can pass the `request_timeout` of the HTTP layer, 30 seconds by
default. The browser then gets `504 request_timeout` instead of the `503`, and
keeps its cookie too.

A read of the data keys fails after 5 seconds and closes its connection. Any other
query outside a transaction, like the lookup of an API token, ends with its request.
Its connection leaves a pool from `baukit_ops::pool_options` within that pool's
`statement_timeout` plus 5 seconds, 34 seconds by default. The generated worker sets
`statement_timeout` to the job timeout, so its limit is 605 seconds by default. A pool
that you build by hand has no such rule, and a dead connection can keep its place in it
until the process restarts. In every pool a connection that the network drops right after its
last answer keeps its place until TCP gives up, on Linux after about 15 minutes.

After a crash during the IdP call the session answers `503` to seven more
requests. That takes about 105 seconds for a client that comes back every 15
seconds. In an app that leaves the retry to the user it takes seven tries.

A sign-out, a sign-in or an erasure ends the session at any time, also while its
token waits. The refresh then stores nothing. What happens to the new token at
the IdP depends on the case:

- The user did not sign in again since the session's last refresh. The refresh
  revokes the token.
- The user signed in again, on this device or another one. The refresh drops the
  token without revoking it. The IdP may have answered that sign-in from its SSO
  session, and revoking the token would end the new session too.
- The refresh gave up before the session ended, because of an error that stays,
  the limit of 256 or the 5 minutes. Nobody has the token any more, so nobody
  revokes it.

A token that nobody revokes stays valid until the IdP expires it, and it is
stored nowhere. The check for a new sign-in and the revocation are two steps. A
user who signs in between them can get a session that the revocation ends, and
signs in once more. Both times of the check come from the database's clock.

The reservation has `rotated_to` set and no tokens, like a replaced row, and
needs no migration. An instance of a release before 0.51.4 ignores it during a
rolling update.

A rotated cookie that comes back works while no newer cookie of the family got
an access token, because every response since may be lost:

- Within `GRACE_WINDOW` (10 seconds) of the last rotation, it gets the newest
  row's access token and no new cookie. This covers parallel tabs that refresh
  at once. `expiresAt` and `expiresIn` end at `LOST_RESPONSE_CAP` at the
  latest, so a browser without the new cookie refreshes while it still can.
- After the grace window and within `LOST_RESPONSE_CAP` (5 minutes) of its own
  replacement, the backend rotates the newest row and sends a new cookie. It
  does so again when that response gets lost too. A recovery doesn't restart the
  5 minutes.
- Otherwise it is reuse. The backend revokes the family, locally and at the
  IdP, and answers `401`.

A refresh can be held up in the backend, because it waits for a connection or for
another refresh of the same session. Meanwhile the browser can already use the
cookie that the other refresh brought. The backend therefore compares when the
request arrived with when a newer cookie was first used. A request that arrived
before that proves no theft. It answers `503` with `Retry-After`, gets no token
and leaves the family alone. When the same old cookie comes in a new request
after that `503`, the backend revokes the family.

The age of a request comes from the monotonic clock of its instance, and the
time of the use from the database, so the clocks of the instances need not
agree. A request that is held up in the network, before it reaches the backend,
counts from its arrival. If the browser used a newer cookie by then, the family
is revoked although nobody stole anything. The browser client refreshes in one
tab at a time, so only a request that a closed or reloaded page left behind can
be such a one.

The TLA+ model in `models/BffSessionFamily/` covers the rotation and grace
rules. Its README lists the lost-response cases that still log a user out.

## OAuth client authentication

The `client-auth` feature sends form requests to an authorization server and proves the client's
identity with the method from the configuration. Use it for token, revocation and introspection
endpoints.

| `method` | Other setting | What it sends |
|---|---|---|
| `none` | none | `client_id` in the form |
| `client_secret_basic` | `client_secret` | the form-encoded id and secret in the `Authorization` header |
| `client_secret_post` | `client_secret` | `client_id` and `client_secret` in the form |
| `client_assertion_file` | `path` | `client_id` and the JWT from the file in the form (RFC 7523) |

`ClientAuth` is a field type for a product's configuration. A setting that the method does not use
stops the process at startup. `client_secret` is a `LiveSecret`, so it follows its file in the
secrets directory.

```rust,no_run
# #[cfg(feature = "client-auth")]
# async fn example(auth: baukit_auth::client_auth::ClientAuth) -> Result<(), Box<dyn std::error::Error>> {
use baukit_auth::client_auth::{OAuthClient, OAuthClientError};
use baukit_egress::{EgressOptions, GuardedClient};
use url::Url;

let egress = GuardedClient::new("idp", EgressOptions::default().with_error_body_limit(4096)?)?;
let client = OAuthClient::new(egress, "orders-api", auth)?;
let token_endpoint = Url::parse("https://identity.example.com/token")?;

match client.post_form(&token_endpoint, &[("grant_type", "client_credentials")]).await {
    Ok(response) => drop(response.into_body()),
    Err(OAuthClientError::Credential(fault)) => tracing::error!(%fault, "fix the configuration"),
    Err(OAuthClientError::ClientRefused { status }) => tracing::error!(%status, "wrong credential"),
    Err(error) => tracing::warn!(%error, "no token"),
}
# Ok(())
# }
```

The egress client needs an error body limit, because the OAuth error code is in the body.

When the server answers a secret with `invalid_client`, or with 401 and `unauthorized_client` as
Keycloak's token endpoint does, the client rereads the secret files and sends the request once more if
the secret changed. Requests that the server refuses at the same time share
the reread. An unchanged secret is not sent again, and neither is an assertion. Both attempts share one
request timeout, so a caller never waits longer than the egress client's `request_timeout`. A refused
client and a credential that cannot be used are logged as warnings with the client id, the method and
the reason.

`client_assertion_file` reads the file for each request, so a renewed token needs no reload. An
expired assertion is not sent and gives `ClientAuthError::AssertionExpired`. The check compares the
`exp` claim with the local clock and allows no difference. It does not verify the token; the server
does that. A missing or broken file fails the first request that needs it, not the startup. A missing
file is looked up a second time, because the kubelet deletes the old directory of a projected volume
while a reader may still follow the old link.

The client sends `client_id` along with the assertion. RFC 7521 makes it optional because the subject
of the assertion names the client. The subject of a Kubernetes token is the ServiceAccount and not the
client id, so the request states both.

If you read the server's discovery document, pass its `token_endpoint_auth_methods_supported` to
`ClientAuth::check_supported` at startup. Without that list, RFC 8414 allows only
`client_secret_basic`. `client_assertion_file` needs `private_key_jwt` in the list.

`none` always passes that check. Servers accept public clients without naming `none`: Keycloak lists it
only with its CIMD feature on. A strict check would stop web logins that work.

`ClientAuth::check_confidential` refuses `none` and an empty secret. Call it where the endpoint serves
only confidential clients, such as introspection and the `client_credentials` grant.

The browser session uses this client for its token requests. Set the method with
`BrowserSessionConfig::with_client_auth`; the default is `none`. Discovery fails with
`IdpDiscoveryError::ClientAuth` when the IdP does not list the method. When the IdP refuses the client,
a refresh answers 503 and keeps the session, because the user's grant is still good.

## ID tokens and secret comparisons

Configure an ID-token verifier with `with_client_id("orders-web")`. ID tokens
must include that client in `aud`. Call
`verifier.verify_id_token(token, expected_nonce).await` with the nonce stored
for that login request. The caller generates the nonce and consumes the login
state once. Normal `verify` does not require a nonce on access tokens.

Access-token verification has no client allowlist by default. Several audiences
require a string `azp`. Use `with_allowed_clients(["orders-web", "orders-mobile"])`
to require `azp` from that list on every access token. For ID tokens, several
audiences require `azp` equal to the configured client ID, and any present `azp`
must equal that client. The ID-token client and access-token allowlist are
independent. Clerk and WorkOS retain their own access-token rules.

Use `baukit_auth::constant_time_eq(expected.as_bytes(), presented.as_bytes())`
for API keys, SCIM tokens, or other secret strings. It uses `subtle` and does
not exit on a differing byte. Input lengths remain observable; compare
fixed-size digests if the lengths must stay private. For HMAC signatures, use
the HMAC implementation's verification function.

## Decision metrics

`establish_principal` and the `Principal` extractor count every bearer
verification in `auth_decisions_total{outcome,reason}`. `outcome` is `allowed`
or `denied`; `reason` is `verified` or the rejection's `AuthRejection::reason`
code. Verification runs in an `authenticate` span with the
`enduser.authenticated` and `auth.decision` fields. A denial logs
`bearer authentication denied` at `info` with the reason only; the verifier's
error text stays at `debug` and the token is never logged. The first
`AuthState::new` or `AuthState::from_shared` in a process registers every pair
at zero.
