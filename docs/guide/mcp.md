# Serve a remote MCP endpoint

At the end of this page your backend serves the Model Context Protocol over Streamable HTTP at
`/mcp`, assistants sign in to it with OAuth, and each tool runs only with the scopes it declares.
It is for product developers who generated a backend with `--mcp` or add `baukit-mcp` to one. baukit
supports remote MCP only, decided in [ADR 0019](../adr/0019-remote-mcp-only.md).

## Generate the MCP crate

```sh
baukit new my-product --backend --mcp --auth oidc   # or --auth clerk, --auth workos
```

The CLI adds a `my-product-mcp` crate to the backend workspace and sets `mcp = true` under
`[capabilities]` in `baukit.toml`. The crate holds the tool adapters, the `mcp-tools` binary that
exports the tool contract to `backend/mcp-tools.json`, and the `tool_drift` test that fails when the
code and the committed contract disagree. The generated `docs/remote-mcp.md` in the product walks
through adding a tool, returning tool errors and adding resources and prompts. Its source is
[`templates/mcp-remote/docs/remote-mcp.md`](../../templates/mcp-remote/docs/remote-mcp.md).

## How the pieces fit

`baukit_mcp::router(config, verifier, services, store, policy)` builds the `/mcp` routes and the
protected resource metadata routes. Its arguments are:

- `config` is a `McpConfig`, loaded from `[mcp]`.
- `verifier` is any `IdentityVerifier` that checks the bearer token and its binding to this
  resource.
- `services` is a `McpServices<T>` built from any `ToolService`, `Arc<T>` included.
  `with_resources` and `with_prompts` add the optional services and change its type parameters.
  `with_tool_labels` sets [the names a person reads](#name-tools-for-people).
- `store` is the rate-limit store for the per-principal quota.
- `policy` is an `AuthenticationPolicy` that turns the verified principal into the effective one,
  or denies it.

Tool logic sits behind a product service trait and takes domain types. The MCP adapter converts
JSON arguments, maps the `Principal` to the product identity and converts results back. Each
`ScopedTool` declares its input and output schemas and the [permissions](#permissions-of-a-tool) a
caller needs. The server checks them before dispatch, and `tools/list` omits tools the caller cannot
call.
Product authorization, such as ownership of a record, still belongs in the service.

`baukit doctor` checks that the product merges the MCP router into its API. It follows a function
that returns `baukit_mcp::router(...)` to its callers, whether they call it unqualified, through a
relative module path such as `compose::mcp::router`, through `crate::`, `self::` or `super::`, or
through the crate name. It also reads the caller's `use` items, including grouped items and `as`
renames, so `use crate::compose::mcp;` followed by `mcp::router(...)` counts. It finds the module of
each file from the `name.rs` and `name/mod.rs` layout, `#[path]` attributes and the `mod`
declarations. It starts at `src/lib.rs`, `src/main.rs` and each binary below `src/bin/`, so the
router function may also be in a module of a binary. Doctor does not follow glob imports
(`use x::*`). When one could reach the router function, the failure names it, and importing the
function by name fixes the check. The caller has to merge the result, directly or through a helper
function that merges the router parameter it receives. A merge counts when the router is wrapped in
`rate_limited(...)` or `protect_routes(...)` under any path or `use` rename, such as
`crate::rate_limits::rate_limited(...)`, or in `baukit_ratelimit::layers(...)`, or in a function of
the same file that returns such a call. The router may pass through other functions first, as in
`rate_limited(guard(mcp), limits)`. After the limiter only `.layer(`, `.route_layer(` and
`.with_state(` may follow. A helper may also take a collection of routers and merge each one, in a
`for router in routers` loop or in a `routers.into_iter().fold(..)` or `.for_each(..)` closure that
calls `.merge(rate_limited(router, ..))`. The caller then passes the MCP router in an array or
`vec!` literal, or in a local array binding, optionally through `.into_iter()`, `.iter()` and
`.chain(..)`. A router that is never merged, or merged without one of these limiters, fails the
check.

The server runs on rmcp 3.17.1 in stateless HTTP mode. It speaks protocol revision 2026-07-28 and
also accepts 2025-11-25 and 2025-06-18. There is no authenticated session cookie, so every request
carries a token and the server verifies it every time.

## Name tools for people

A client that asks a person to approve a tool call has only names such as `move_item` and `target`.
You can give it names for people, which it shows next to these. Set them with
`McpServices::with_tool_labels`, in every language of your app:

```rust
fn tool_labels() -> ToolLabels {
    ToolLabels::new(["de", "en"]).tool(
        "move_item",
        ToolLabel::new([("de", "Eintrag verschieben"), ("en", "Move item")])
            .field("target", [("de", "Ziel"), ("en", "Target")]),
    )
}
```

`tools/list` sends them as `_meta["baukit/labels"]`. The client has to know this key. A title has at
most 60 characters and a field label at most 40, both on one line and without a space at the start or
end. Because a client may refuse a label with an invisible character, the backend refuses control and
bidi characters, soft hyphens, zero-width characters, blank fillers, variation selectors as in some
emoji, and tag characters. The backend does not start when a label names an unknown tool or argument,
when a language is missing, or when two arguments of a tool have the same label. The
[crate README](../../rust/crates/baukit-mcp/README.md#tool-labels) lists every rule and the exact
shape.

If you write a client, show the labels next to the tool name and the arguments, never in their place.
They come from the server that asks for the approval. They are untrusted text, so render them as
plain text, without Markdown, HTML or links.

A person decides by these texts, so keep them in the code and do not build them from user data or from
the output of a model. `mcp-tools.json` holds them, so a changed label shows up in review. The
generated `tool_drift` test compares that file with `exported_services()`, which describes the same
services that the router gets. `tool_schema` and `capability_schema` take plain tool definitions and
do not see labels.

## Configure the endpoint

`McpConfig` reads these keys from `[mcp]` or from `<PREFIX>__MCP__*` environment variables. Lists
are JSON arrays in the environment.

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `false` | Mount `/mcp` |
| `resource_url` | empty | The canonical public URL ending in `/mcp`, used as the token audience |
| `issuer` | empty | The authorization server named in the metadata |
| `jwks_uri` | unset | Fetch signing keys here instead of through discovery |
| `oauth_client_ids` | empty | Clerk only: accept tokens of these OAuth clients and no others |
| `required_scopes` | empty | Clerk only: scopes every token must carry when `oauth_client_ids` is empty |
| `introspection_client_id` | unset | Confidential client that introspects tokens at Keycloak |
| `introspection_client_auth` | unset | How that client authenticates: `method` and its `client_secret` or `path` |
| `allowed_hosts` | empty | Exact `Host` values to accept |
| `allowed_origins` | empty | Browser origins to accept |
| `max_request_body_bytes` | 32768 | Request body limit |
| `requests_per_minute` | 60 | Quota per API token, or per issuer, subject and OAuth client |
| `user_requests_per_minute` | `requests_per_minute` | Quota per product user after the `AuthenticationPolicy` resolves the principal, shared by all of that user's tokens and clients |

`McpConfig::validate` rejects the configuration at startup when the resource URL, issuer or an
origin is not HTTPS or loopback HTTP, when the resource path is not `/mcp`, when `oauth_client_ids`
has a blank entry, when `allowed_hosts` is empty, when the body limit is zero or when either quota is
zero. Use HTTPS outside loopback development and the shared Redis rate-limit store outside local
development.

`jwks_uri` helps when containers cannot reach the public issuer. It changes where keys come from,
not the expected issuer or the authorization server in the metadata. In the generated Compose
`backend` profile the OIDC flavor fetches keys from
`http://keycloak:8080/realms/NAME/protocol/openid-connect/certs` while the issuer stays the
browser-visible URL.

### Chart values

The `baukit-app` chart has an `mcp` block, with these defaults in
`deploy/chart/baukit-app/values.yaml`:

```yaml
mcp:
  enabled: false
  resourceUrl: ""
  issuer: ""
  jwksUri: ""
  allowedHosts: []
  allowedOrigins: []
  maxRequestBodyBytes: 32768
  requestsPerMinute: 60
```

With `enabled: true` the chart sets `MCP__RESOURCE_URL`, `MCP__ISSUER`, `MCP__ALLOWED_HOSTS`,
`MCP__ALLOWED_ORIGINS`, `MCP__MAX_REQUEST_BODY_BYTES`, `MCP__REQUESTS_PER_MINUTE` and, when set,
`MCP__JWKS_URI`. Rendering fails when `resourceUrl`, `issuer` or `allowedHosts` is empty. When `route.enabled`
is true, the chart adds exact paths for `/mcp`, `/.well-known/oauth-protected-resource` and
`/.well-known/oauth-protected-resource/mcp`. A generated product's `deploy/values.yaml` turns MCP on
with example hosts, while the runtime default stays off.

For the bundled OIDC realm, set the Keycloak MCP audience mapper to the same public resource URL.

## The OAuth flow

1. A request without a valid token gets 401 with a `resource_metadata` URL and the initial scopes in
   `WWW-Authenticate`.
2. The client reads the RFC 9728 protected resource metadata and finds the authorization server.
3. The client signs in with authorization code and PKCE S256, sends the resource URL in the
   authorization and token requests, and then sends the access token on every MCP request.
4. The backend checks signature, issuer, token binding and expiry, then runs the authentication
   policy before discovery or execution.
5. A tool whose scope the token lacks gets 403 `insufficient_scope` with the required scopes. The
   client can sign in again and ask for them too.

This follows [MCP authorization 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization).

### Permissions of a tool

A tool, a resource, a resource template and a prompt each have a list `permissions`, and the caller
needs all of them. They are the same `Permission` constants that the [access table of the
routes](auth.md#say-who-may-use-each-route) uses, such as `notes:read`. In a generated product they
are in `access.rs` of the `-api` crate, which the MCP crate depends on. The name of the permission
is also the OAuth scope. The router does not start when a list is empty or a name is not
`<resource>:<action>`.

The actions decide the hints that a client reads before it runs a tool:

| Action | `readOnlyHint` | `destructiveHint` | `openWorldHint` |
|---|---|---|---|
| `read` | true | false | false |
| `write` | false | false | false |
| `delete` | false | true | false |
| `send` | false | false | true |
| `spend` | false | false | false |
| `fetch` | false | false | true |

With several permissions, `readOnlyHint` is true only when every action is `read`, and each of the
other two is true when one action sets it. `fetch` is not read-only, because the address it loads can
carry private text out of the product.

`ScopedTool::annotations` replaces single hints and adds `idempotentHint` and a title. Set
`destructive(true)` on a `write` tool that overwrites or ends something the user cannot get back. The
router does not start when a tool with any action but `read` claims `read_only(true)`.

### Scopes at first contact

Clients request the scopes that the first 401 names. The 401 challenge and `scopes_supported` in the
metadata hold the same list:

- every permission of a tool, resource, resource template or prompt that is marked with
  `Permission::on_by_default`.
- `mcp.required_scopes`, because the verifier rejects a token without them.

```rust
use baukit_mcp::Permission;

pub const NOTES_READ: Permission = Permission::new("notes:read").on_by_default();
pub const JOURNAL_READ: Permission = Permission::new("journal:read");
pub const NOTES_WRITE: Permission = Permission::new("notes:write");
```

Mark a read that is harmless for every user. Leave health, finance and journal data unmarked, so that
the user turns it on. Only a `read` permission can carry the mark, and the router does not start with
any other.

Mark at least one permission. Without a mark and without `mcp.required_scopes` the server sends
neither `scope` nor `scopes_supported`, and the client chooses what to request. A client that then
gets a token without scopes sees an empty tool list.

`tools/list` omits a tool the token cannot call. A client that signed in with the initial scopes does
not see the other tools, and it gets the 403 that names their scope only when it calls one by name.

A client may request a scope that `scopes_supported` does not list. The authorization server still has
to offer it: in Keycloak, add each write scope to the MCP client's optional client scopes.

### Let the user decide per client

`ClientGrantPolicy` wraps the product's `AuthenticationPolicy` and adds the stored grant of the client
to the decision. A client then has only the scopes that the token carries and the user allows:

```rust
use baukit_auth::client_grant::{ClientGrantStore, GrantCheck, GrantOwner};
use baukit_mcp::{AuthenticationPolicy, ClientGrantPolicy};

fn policy(
    selected: impl AuthenticationPolicy,
    check: GrantCheck<impl ClientGrantStore, impl GrantOwner>,
) -> impl AuthenticationPolicy {
    ClientGrantPolicy::new(selected, check)
}
```

- A tool that the grant does not allow answers a tool error with the code `grant_required`. Its text
  names the permission and the settings page, so the model can tell the user. Resources and prompts
  answer a JSON-RPC error with the same data.
- A revoked, expired or unnamed client gets HTTP 403 `{"error":"grant_required"}` with `message` and
  `manageUrl`. Neither answer has a `WWW-Authenticate` header, because a new sign-in does not help.
- A write above the daily limit of the client answers a tool error with the code `grant_limit_reached`,
  the `limit`, `resetsAt` and `manageUrl`. Its text tells the model that a retry before then does not
  help. Reads go on.
- When the user wants to approve each use of a permission, a tool with `asks_first: true` stores the action and
  returns `ApprovalRequired` as its error, with the code `approval_required`, the `actionId` and the `manageUrl`.
  A tool with `asks_first: false` answers `must_ask_first` and does not run. Under a policy without
  `ClientGrantPolicy`, every tool answers `must_ask_first` to an API token that has to ask, so wrap the policy when
  the product offers askable permissions.
- When the user limited the client to chosen objects, a tool with `selects: false` answers `selection_unsupported`, and
  `tools/list` leaves it out. So does every resource and prompt. A tool with `selects: true` filters its queries with
  `Principal::selection`, and an object that is not chosen does not exist for it.
- A question that the user rejected in the last 24 hours answers `action_rejected`, so the agent stops asking.
- A scope that only the token lacks still answers 403 `insufficient_scope`.

`Principal::caller` returns the caller for `Caller::recheck`, which a tool calls before its write
commits. See [connected OAuth clients](../../rust/crates/baukit-auth/README.md#connected-oauth-clients).

### Failures and quotas

Identity failures that are not the client's fault do not ask the client to sign in again. Neither
of these responses sends `WWW-Authenticate`:

- A temporary failure answers 503 `{"error":"identity_unavailable"}` with `Retry-After: 5`. This
  covers token store outages, connection and body-read failures, discovery and JWKS timeouts, and
  provider 408, 429 and 5xx responses.
- Invalid provider metadata or JWKS, other provider 4xx responses and server configuration errors
  answer 500 `{"error":"identity_misconfigured"}`.

Every verified request spends two buckets. The identity bucket belongs to one API token, or to one
issuer, subject and OAuth client, and holds `requests_per_minute`. The user bucket belongs to the
subject the `AuthenticationPolicy` resolves, so all of a user's tokens and clients share it. It holds
`user_requests_per_minute`, or `requests_per_minute` when that is unset. Store keys are
`mcp:<bucket>:<sha256 hex>`, so no issuer, subject or client id lands in Redis. Over either quota
the server answers 429 `rate_limited` with `Retry-After`. If the store is down it answers 503
`rate_limit_unavailable`, also with `Retry-After`. Rejected bearer tokens count against one shared bucket per resource, so a
flood of bad tokens turns into 429 as well.

The bundled OIDC realm pre-registers its clients. It enables no anonymous dynamic registration and
does not depend on Client ID Metadata Documents. Keycloak's custom audience mapper binds the MCP
client to one resource even where Keycloak ignores the OAuth `resource` parameter.

## Keep REST and MCP tokens apart

The generated backend builds two verifiers: one for REST routes from `[auth]`, and `mcp_verifier`
in `backend/crates/<app>-bin/src/identity.rs` for `/mcp`. Keep assistant tokens on the MCP resource
audience and grant them only the tool scopes they need. A token that also carries the REST audience
can call ordinary product routes unless the REST verifier restricts clients.

`auth.authorized_parties` is that restriction for OIDC. A nonempty list requires a matching `azp`,
so a token from a foreign OAuth client cannot become a REST session even when it carries the REST
audience. The list is empty by default. MCP does not inherit it. The [auth guide](auth.md#restrict-the-clients-with-authorized_parties)
has the details.

## Connect clients

For Claude Code, register a public client with a fixed callback port. The bundled OIDC realm
supplies `my-product-mcp`, with the redirect `http://localhost:18888/callback`:

```sh
claude mcp add --transport http --client-id my-product-mcp --callback-port 18888 my-product https://mcp.example.com/mcp
```

Run `/mcp` in Claude Code and authenticate. The public client has no secret. See
[Claude Code MCP configuration](https://code.claude.com/docs/en/mcp).

In Claude Desktop, open Customize, then Connectors, and add a custom connector with the public HTTPS
`/mcp` URL. Choose "Use your own OAuth client" and enter the client ID with no secret. The bundled
realm registers `https://claude.ai/api/mcp/auth_callback`. Remote connectors connect through
Anthropic's servers, so the resource and the issuer must be reachable from the internet. See
[remote connector configuration](https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp).

### Clerk

Set `mcp.issuer` to the Clerk Frontend API URL, choose JWT access tokens in the OAuth application
settings and require PKCE S256. Clerk does not document how to bind a token to a resource, so the
generated `mcp_verifier` binds it another way:

- With clients in `mcp.oauth_client_ids`, `ClerkOAuthVerifier` checks signature, exact issuer, expiry
  and that the signed `client_id` is in the list. Each tool still checks its scope. Pre-register a
  public client for this resource only and register `items:read` as a custom scope. A service that
  signs in with an OAuth client of its own gets a second entry:

  ```toml
  [mcp]
  oauth_client_ids = ["client_for_mcp_users", "client_for_the_assistant"]
  ```

- Clients that register through Clerk's dynamic registration get a new `client_id` each time. Leave
  `mcp.oauth_client_ids` empty and set `mcp.required_scopes`. `ClerkMcpVerifier` then requires a
  nonempty signed `client_id` and every required scope. Give the scopes a product prefix, such as
  `my-product:items:read`, so a token for another product on the same Clerk instance cannot carry
  them.

Every listed client must belong to this MCP resource alone. The verifier does not check an audience in
Clerk's OAuth tokens, so a token that a listed client got for another product opens this one too. Never
list a client that serves several products. Register one client per product instead, and grant each
only the scopes it needs.

When both keys are set, the list decides. The verifier then does not check `mcp.required_scopes`, and
the server only names them in its 401 challenge and metadata.

Startup fails when neither key is set, and when the list has a blank entry. The generated `config/local.toml` sets
`required_scopes = ["items:read"]` against the local Keycloak realm. See
[Clerk MCP setup](https://clerk.com/docs/expressjs/guides/ai/mcp/build-mcp-server).

### WorkOS

Enable WorkOS Connect, configure the public `/mcp` URL as a resource indicator and register the tool
scopes. Set `mcp.issuer` to the AuthKit domain's OAuth issuer, such as
`https://example.authkit.app`. The generated verifier fetches keys from `<issuer>/oauth2/jwks` and
requires the exact resource URL in `aud`, so a REST token or a token for another resource fails.
Register a Connect client with the MCP client's callback and PKCE S256. See
[WorkOS Connect MCP setup](https://workos.com/docs/authkit/mcp).

## Personal access tokens

To accept PATs at `/mcp` too, wrap the MCP verifier in `baukit_auth::ApiTokenVerifier` before passing
it to the router:

```rust
let verifier = Arc::new(baukit_auth::ApiTokenVerifier::new(
    tokens,
    mcp_verifier(&config.product.auth, &config.product.mcp).await?,
));
let mcp = baukit_mcp::router(config.product.mcp.clone(), verifier, services, store, policy).await?;
```

This snippet is not compiled by any test. `tokens` is the product's `ApiTokenService`. MCP uses a
PAT's grants as its effective scopes, so issue grants that match the registered tool, resource and
prompt scopes. A PAT sees no tool whose scope it lacks. `baukit_auth::Principal::scopes()` stays
empty for API-token identities.

`ApiTokenVerifier` uses the token owner's UUID as the subject and has no issuer or client ID. If the
owner is an internal user id, give the service an `ApiTokenAuditAccount` that resolves the
authentication subject, with `ApiTokenService::with_audit_account`. The next request sees a revocation.

## Choose an authentication policy

`AuthenticationPolicy::authenticate` receives the verified `baukit_auth::Principal` and the bearer
token on every request. It returns the effective `baukit_mcp::Principal` or a `PolicyDenial`. Both
`tools/list` and `tools/call` use the effective scopes. A policy can narrow scopes with
`with_scopes` but never add or restore them.

- `JwtOnlyPolicy` is the generated default, returned by `authentication_policy` in the MCP crate.
  OIDC revocation then takes effect when the JWT expires.
- `KeycloakIntrospectionPolicy` asks Keycloak on each request, behind a cache. The generated
  `mcp_policy` selects it when both `mcp.introspection_client_id` and
  `mcp.introspection_client_auth` are set, and fails at startup when only one is set, when the method
  is `none` or when the provider is not OIDC.

The introspection adapter posts the token with the configured client authentication and intersects the
returned scopes with the JWT's grants. The methods are `client_secret_basic`, `client_secret_post` and
`client_assertion_file`, described in the `baukit-auth` README. The adapter reads no discovery document,
so a method that Keycloak does not accept fails the first request and not the startup. Its defaults are a 2 second timeout for the whole check, a 5 second cache
lifetime and 1,024 cached results. The cache keys on SHA-256 token hashes, and its lifetime never
exceeds 30 seconds or the token's expiry. Set `cache_ttl` to zero for a check on every request.
Provider errors answer 503 `authentication_policy_unavailable` with no fallback to the JWT grants.
Inactive tokens answer 401 `invalid_token`.

Keycloak only lets confidential clients introspect. Add a confidential backend client with client
authentication and no interactive flow, and store its secret in the deployment secret store. The
[auth guide](auth.md#authenticate-to-the-provider-and-rotate-the-credential) covers rotation. Give
the MCP public client a second audience mapper with `included.client.audience` set to that backend
client ID, and keep the first mapper with `included.custom.audience` set to the resource URL.
Keycloak 26.8 requires the introspecting client in the token audience. See the
[Keycloak upgrading guide](https://www.keycloak.org/docs/26.8.0/upgrading/#_migrating_to_26_6_2).

`KeycloakIntrospectionPolicy` rejects PAT principals as `PolicyDenial::Inactive` without sending them
to Keycloak. A product that accepts both kinds branches first:

```rust
let effective = if principal.api_token().is_some() {
    baukit_mcp::Principal::from(principal.clone())
} else {
    introspection.authenticate(principal, bearer_token).await?
};
```

This snippet is not compiled by any test. A product policy can also check erasure fences, resolve
the linked account, consume a product quota and return `effective.with_subject(account_id)`. Keep
those checks outside the introspection cache. Return `PolicyDenial::Inactive` for an erased account,
`InsufficientScope(scopes)` for a missing grant, `Unavailable` for a failed check and
`RateLimited(duration)` for a product quota. They answer 401, 403, 503 and 429.

## Read suite links from MCP

Products that use suite links can enable the `suite` feature of `baukit-mcp` and register the
opt-in `list_suite_links` tool. No tool is registered by default. From the
[baukit-mcp README](../../rust/crates/baukit-mcp/README.md):

```rust
let services = baukit_mcp::McpServices::new(product_tools)
    .with_suite_links(suite_link_service, suite_owner_resolver);
```

Pass an `Arc<SuiteLinkService>`, or an `Arc` of any `SuiteLinksRead` adapter, and a
`SuiteOwnerResolver`, by value or as `Arc<T>`. The resolver maps `principal.verified_identity()` to an admitted
product account and returns `None` for an identity without one. The tool never treats a
UUID-shaped IdP subject as an account ID and never reads an owner from tool arguments. An unmapped
identity gets an `isError` result with the code `unauthenticated` before any link is read.

The tool requires `links:read`. It takes `{}` or `{"after":"<last link UUID>"}`, sorts by link
UUID and returns at most 100 links per page:

```json
{
  "links": [{
    "id": "0199ba71-6000-7000-8000-000000000001",
    "peerApp": "beta",
    "sends": ["alpha.activity.completed"],
    "receives": ["beta.activity.completed"],
    "status": "active",
    "createdAt": "2026-10-06T09:00:00Z",
    "updatedAt": "2026-10-06T09:00:00Z"
  }],
  "nextCursor": null
}
```

`sends` and `receives` are event scopes from this product's side. `status` is `active`,
`needs_attention` or `revoked`. Results hold no tokens, secrets or remote subjects. Each page loads
the owner's full link list through the existing suite read, so paging bounds the response but not
the query, and there is no snapshot across concurrent changes. `mcp-tools` and
`tool_drift` see `list_suite_links` when `services` in the product's MCP crate adds it. Then re-export
`backend/mcp-tools.json`.
The [suite guide](suite-and-platform.md) explains links.

## Reference

- [baukit-mcp README](../../rust/crates/baukit-mcp/README.md)
- [baukit-auth README, personal access tokens](../../rust/crates/baukit-auth/README.md#personal-access-tokens)
- [Template MCP doc: add a tool, errors, resources and prompts](../../templates/mcp-remote/docs/remote-mcp.md)
- [ADR 0019: remote MCP only](../adr/0019-remote-mcp-only.md)
- [ADR 0017: identity providers and bearer verification](../adr/0017-identity-providers-and-bearer-verification.md)
- [ADR 0015: request admission](../adr/0015-request-admission.md)
- [Chart values](../../deploy/chart/baukit-app/values.yaml)
- [The auth guide](auth.md)
- [The suite and platform guide](suite-and-platform.md)
