# Changelog

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

### Breaking

- `ScopedTool` has the required fields `asks_first` and `selects`. Tools without `selects` are hidden from and closed to a credential limited to chosen objects.

### Added

- `From<GrantLimitReached> for ToolError` maps a refused daily write or spend limit to `grant_limit_reached`.
- `ApprovalRequired` lets a tool ask the owner before running an action.
- In a tool call, `Principal::caller` carries the permissions of the called tool.

### Fixed

- An API token that has to ask first is refused with `must_ask_first` on every tool when the policy is not wrapped in `ClientGrantPolicy`. Before, a tool with `asks_first: true` ran at once.

## [0.53.0] - 2026-12-29

### Added

- `ClientGrantPolicy` wraps the authentication policy of `/mcp` and applies the stored grant of an OAuth client. A tool without the needed permission answers `grant_required` with the address of the settings page. `Principal::caller` returns the caller for `Caller::recheck`.

### Changed

- **Breaking:** `PolicyDenial` has the variant `GrantRequired`. A `match` without a wildcard arm needs this new arm.
- **Breaking:** `permissions` replaces `required_scopes` on `ScopedTool`, `ScopedResource`, `ScopedResourceTemplate` and `ScopedPrompt`. Each is a `Permission` of the form `<resource>:<action>`, and its name is the OAuth scope.
- **Breaking:** the actions of the permissions decide the hints of a tool. Only `read` is read-only, `delete` is destructive, `send` and `fetch` are open world. A `write` tool is no longer destructive unless its `annotations` say so. The router refuses `readOnlyHint` true on a tool that does more than read.
- **Breaking:** the first `401` challenge and `scopes_supported` name the permissions marked with `Permission::on_by_default`, plus `McpConfig::required_scopes`. A server with neither names no scope.
- A failed rate limit store writes the ERROR line `the rate limit store of MCP failed` with the cause and the SQLSTATE. Before, the client got `rate_limit_unavailable` and no log line said why.
- `ClientGrantPolicy` writes one ERROR line when a grant cannot be read, `MCP answered as unavailable` with the cause and without values of a row.

### Removed

- **Breaking:** `ScopedTool::read_only` and `McpServices::with_initial_scopes`.

### Fixed

- The future of a tool, a resource or a prompt lives on the heap. A tool that keeps much data across an `await` no longer overflows the stack of a Tokio worker, which ended the process of a debug build.
- The `503 rate_limit_unavailable` of `/mcp` has `Retry-After: 1`, like the other rate limits. The header was missing.
- The `Retry-After` of a `429` from `/mcp` is rounded up to whole seconds. It was rounded down, so a client that waited exactly that long could be refused again.

## [0.52.0] - 2026-12-25

### Added

- `McpServices::with_tool_labels` names tools and their arguments for people, in every language of the product. `tools/list` and `service_schema` carry the names in `_meta["baukit/labels"]`. A tool without a label is sent as before.
- `McpConfigError::ToolLabel` names the tool, the field and the language of a refused label. A `match` on `McpConfigError` without a wildcard arm needs this new arm.

### Changed

- **Breaking:** `McpConfig::oauth_client_ids`, a list, replaces `oauth_client_id`. The old key fails the load, in the file and in the environment. `McpConfig::validate` refuses a blank entry.

## [0.51.4] - 2026-12-23

### Changed

- An outage of the key set logs one error line per key fetch, or per minute and cause, with `baukit_auth::VerificationFailureLog`. The single request logs at debug.
- While the key set answers `404`, every request answers `500` until the next fetch. Before, only the request that fetched did, and the others answered `503`.
- The first `401` challenge and `scopes_supported` name only the scopes of read-only tools, resources and prompts, plus `McpConfig::required_scopes`. A server with only write tools still names all its scopes, and the `403` for a tool still names that tool's scopes. Call `McpServices::with_initial_scopes` when clients should ask for write access at the first sign-in.

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

## [0.46.0] - 2026-12-14

## [0.45.0] - 2026-12-13

- Breaking: `KeycloakIntrospectionConfig::client_auth` replaces `client_secret`, also as the third argument of `new`, and takes any `baukit_auth::client_auth::ClientAuth` but `none`. `McpConfig::introspection_client_auth` replaces `introspection_client_secret`; the old setting stops the process at startup. The old setting sent HTTP Basic, which is `client_secret_basic`. See `docs/migrations/oauth-client-auth.md`.

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

## [0.42.0] - 2026-12-11

### Fixed

- The HTTP transport answers a request whose `id`, or a cancel notification whose `params.requestId`, is a non-integer number with HTTP 400 and JSON-RPC error -32600 instead of passing it on.

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

- Each API token and each OAuth client of a subject now gets its own identity bucket. Before, every client of one issuer and subject shared a bucket.
- The per-user bucket is on by default. With `user_requests_per_minute` unset it uses `requests_per_minute`, so one user across all tokens and clients gets the same per-minute limit as one identity. Set `user_requests_per_minute` higher to give a user with several clients more room.
- Rate-limit store keys are now `mcp:<bucket>:<sha256 hex>` and no longer hold issuers, subjects or client ids in plain text. Existing keys change, so every counter restarts once after the upgrade.

## [0.36.1] - 2026-12-02

- Add `McpConfig::user_requests_per_minute`. When set, every request also spends a per-minute bucket keyed by the resolved product user, so a user reached through several identities, API tokens or OAuth clients has one limit. Unset keeps the per-identity bucket only.

## [0.36.0] - 2026-12-01

- Zero registration uses `increment(0)` and runs on every construction, with no process-wide guard.

- Add `mcp_tool_calls_total{tool,outcome}` and `mcp_tool_duration_seconds{tool}`, an `mcp tool` span and one log line per tool call.

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: `ToolService`, `ResourceService`, `PromptService`, `AuthenticationPolicy` and `SuiteOwnerResolver` return `impl Future + Send` and are implemented for `Arc<T>`. The `*Future` aliases are removed. `McpServices<T, R = NoResources, P = NoPrompts>` holds its services by value, `with_resources`, `with_prompts` and `with_suite_links` change its type, and `router` is generic over the verifier, store, policy and services. New `SelectedPolicy` enum for a runtime choice between the product policy and Keycloak introspection, and `suite_links_definition()`. See `docs/migrations/generic-ports.md`.

## [0.33.0] - 2026-11-28

### Changed

- `McpConfig` derives `Serialize` for the `baukit-config` default layer. `introspection_client_secret` is `#[serde(skip_serializing)]`.

### Fixed

- `mcp_requests_total` and `mcp_request_duration_seconds` are in a scrape once `router` mounts the MCP layer. The counter starts as one zero series without a `status` label.

## [0.32.0] - 2026-11-27

- A `503 authentication_policy_unavailable` answer carries `Retry-After: 5`. An open `mcp-introspection` circuit fails fast as that answer without calling Keycloak.
- The Keycloak introspection client uses the destination name `mcp-introspection`.

## [0.31.0] - 2026-11-26

### Changed

- A POST body that is not JSON gets `400 invalid_json` before dispatch.
- Malformed or rejected bearer tokens share one rate-limit bucket per resource and get `429` once it is spent, instead of an unlimited stream of `401`s.
- Resource templates no longer match `.`, `..` or their percent-encoded forms as a segment.
- Rate-limit keys are length-prefixed, so parts with `:` in them can no longer collide. Existing buckets reset once after the upgrade. See [docs/migrations/boundary-hardening.md](../../../docs/migrations/boundary-hardening.md).

## [0.30.6] - 2026-11-26

## [0.30.5] - 2026-11-26

## [0.30.4] - 2026-11-25

## [0.30.3] - 2026-11-24

## [0.30.2] - 2026-11-24

## [0.30.1] - 2026-11-24

## [0.30.0] - 2026-11-23

## [0.29.0] - 2026-11-23

## [0.28.8] - 2026-11-22

## [0.28.7] - 2026-11-22

## [0.28.6] - 2026-11-22

## [0.28.5] - 2026-11-22

## [0.28.4] - 2026-11-19

## [0.28.3] - 2026-11-19

## [0.28.2] - 2026-11-18

## [0.28.1] - 2026-11-18

- The Keycloak introspection tests run Keycloak 26.8.2 pinned by digest instead of 26.8.0.

## [0.28.0] - 2026-11-17

## [0.27.4] - 2026-11-17

## [0.27.3] - 2026-11-17

## [0.27.2] - 2026-11-17

## [0.27.1] - 2026-11-17

## [0.27.0] - 2026-11-17

## [0.26.7] - 2026-11-17

## [0.26.6] - 2026-11-17

## [0.26.5] - 2026-11-17

## [0.26.4] - 2026-11-16

## [0.26.3] - 2026-11-16

## [0.26.2] - 2026-11-16

## [0.26.1] - 2026-11-16

## [0.26.0] - 2026-11-16

## [0.25.2] - 2026-11-13

## [0.25.1] - 2026-11-13

## [0.25.0] - 2026-11-13

## [0.24.0] - 2026-11-12

## [0.23.0] - 2026-11-12

## [0.22.0] - 2026-11-11

## [0.21.0] - 2026-11-10

## [0.20.0] - 2026-11-10

## [0.19.2] - 2026-11-08

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

### Changed

- `KeycloakIntrospectionPolicy` sends introspection requests through a `baukit-egress` `GuardedClient` that reaches only the issuer's scheme, host and port, with the 32 KiB response limit enforced by the guard. The `reqwest` dependency is replaced by `baukit-egress`.

## [0.18.3] - 2026-11-07

## [0.18.2] - 2026-11-06

## [0.18.1] - 2026-11-05

## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

- `McpConfig` has `required_scopes`, the scopes every token must grant when Clerk MCP clients register dynamically. It defaults to empty.

## [0.15.0] - 2026-11-02

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

## [0.13.0] - 2026-10-31

## [0.12.2] - 2026-10-31

## [0.12.1] - 2026-10-31

## [0.12.0] - 2026-10-30

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

- Seed effective MCP scopes from verified API-token grants. Policies can only narrow
  them; OIDC scopes and `baukit-auth::Principal::scopes()` keep their existing behavior.
- Behavior change: a product that already routes API tokens to `/mcp` grants each token the MCP
  tools its stored grants match after upgrading. Before, every such token had no scopes. Check
  that issued grants use MCP scope names only where tool access is intended.
- Reject API-token principals in Keycloak introspection without forwarding their secrets.
  Document PAT verifier wiring, subject mapping and per-request revocation checks.

## [0.11.0] - 2026-10-22

- Return HTTP 503 with the flat `{"error":"identity_unavailable"}` body and
  `Retry-After: 5` for temporary identity-verification failures, including OIDC
  body-read failures and provider 408, 429, or 5xx responses. Fully received but
  invalid provider metadata or JWKS documents, other provider 4xx responses, and
  server configuration errors return HTTP 500 with
  `{"error":"identity_misconfigured"}` and no `Retry-After`. Both responses omit
  the OAuth challenge and log a safe cause at error level. Invalid credentials
  still return 401.
- Add the optional `suite` feature and `McpServices::with_suite_links` to register `list_suite_links`. It requires `links:read`, resolves the admitted product owner through `SuiteOwnerResolver`, reads through `SuiteLinksRead`, and returns credential-free link metadata in pages of 100.
- `SuiteLinksTool::new` and `McpServices::with_suite_links` require an explicit owner resolver. Unmapped identities receive an `unauthenticated` tool error before links are read. This changes the constructor signatures introduced in this unreleased change.

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

## [0.10.28] - 2026-10-14

## [0.10.27] - 2026-10-14

## [0.10.26] - 2026-10-13

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

## [0.10.23] - 2026-10-12

## [0.10.22] - 2026-10-12

## [0.10.21] - 2026-10-12

## [0.10.20] - 2026-10-12

## [0.10.19] - 2026-10-11

## [0.10.18] - 2026-10-11

## [0.10.17] - 2026-10-11

## [0.10.16] - 2026-10-11

## [0.10.15] - 2026-10-11

## [0.10.14] - 2026-10-11

## [0.10.13] - 2026-10-10

## [0.10.12] - 2026-10-10

## [0.10.11] - 2026-10-10

## [0.10.10] - 2026-10-10

## [0.10.9] - 2026-10-10

## [0.10.8] - 2026-10-09

## [0.10.7] - 2026-10-09

## [0.10.6] - 2026-10-09

## [0.10.5] - 2026-10-08

## [0.10.4] - 2026-10-08

## [0.10.3] - 2026-10-08

## [0.10.2] - 2026-10-08

## [0.10.1] - 2026-10-08

## [0.10.0] - 2026-10-08

- Breaking: `ToolService::call` and `ResourceService::read` take a `CancellationToken` as their final argument. The token signals client cancellation and HTTP disconnects. Cancellation notifications apply only to active requests from the same issuer, subject and OAuth client. Concurrent calls from that caller must use distinct request IDs.
- Breaking: `ScopedTool` requires an `annotations` field. Use `ToolAnnotations::default()` to keep the read/write defaults. Tools can override each hint and title. Drift exports include the overrides.
- Let `McpServices` set the product server name, version, title and initialize instructions.
- Add a server success text prefix without changing structured content or errors.

## [0.9.0] - 2026-10-07

- Validate internal JWKS overrides separately from the public issuer. Reject unknown config fields and correct migration scope instructions.

- Add product-defined structured and text-only tool errors. Use `ToolError::new` instead of struct literals for the default error.
- Add optional scoped resource and prompt services, scope-filtered discovery, safe errors, and committed definition exports. The router takes `McpServices` with tools required and resources and prompts optional.

- Check tool, resource and prompt scopes in the HTTP authorizer. Report denied requests as 403 in request metrics.
- Accept a shared IdentityVerifier and configured authorization-server metadata. Keep token binding in the supplied verifier.

## [0.8.0] - 2026-10-07

- Add an authentication policy port with effective principals and scopes, typed denials, and policy metrics. Add fail-closed Keycloak introspection with bounded token-hash caching and timeout. The router now requires an explicit policy.

- Add OAuth-protected Streamable HTTP mounting, exact Host and Origin checks, scoped tool service ports, discovery metadata, body limits, rate limits, and request metrics.
