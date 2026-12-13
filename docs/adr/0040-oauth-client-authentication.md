# ADR 0040: Every OAuth client authenticates through one configurable type named after the standard methods

## Status
Accepted, 2026-12-12.

## Context
A backend calls token, revocation and introspection endpoints from the browser session, MCP
introspection, Keycloak account deletion and the suite hub client. Each of them had its own code and one
fixed method, and each took a client secret. Providers do not all accept the same method.

A cluster can also prove who a pod is with a short-lived ServiceAccount token. A client that can only
send a secret cannot use that, so the secret has to exist, be stored and be rotated. A rotation without
two valid secrets refused requests, and the browser session ended sessions because of it.

## Decision
- `baukit_auth::client_auth::ClientAuth`, behind the feature `client-auth`, has four variants: `None`,
  `ClientSecretBasic`, `ClientSecretPost` and `ClientAssertionFile`. Configuration selects one with the
  key `method`. Unknown keys are errors. `OAuthClient` sends every form request with it through
  `baukit-egress`.
- The settings are `auth.browser_session.client_auth`, `auth.identity_admin_client_auth`,
  `mcp.introspection_client_auth` and `HubClientConfig::client_auth`.
- Secrets are `LiveSecret` values ([ADR 0039](0039-secret-reload.md)). After `invalid_client` or a 401
  `unauthorized_client`, the client rereads the secret files once and repeats the request only if the
  secret changed. Both attempts share one request timeout.
- `ClientAssertionFile` reads a JWT from a file on each request and sends it as a JWT bearer assertion.
  It does not send an expired token and does not repeat a refused one. The chart's projected
  ServiceAccount token is such a file.
- `check_supported` compares the method with the discovery document. The browser session fails at
  startup when the provider does not list it. The Keycloak deleter fails its probe, so a new API pod
  does not become ready. Introspection and the hub client read no discovery document, so there a wrong
  method fails the first request. `check_confidential` refuses `None` for introspection, deletion and the hub.
- A refused client is not a refused user. The browser session answers 503 and keeps the session,
  introspection answers 503, and account deletion stays retryable for every provider. A 401 that
  refuses the Clerk or WorkOS API key counts the same as a Keycloak token the server does not issue.
- A broken credential stops a pod that starts, not one that works. The API becomes ready after its first
  successful deletion probe. A later refusal fails the `identity_provider_probe` diagnostic and its
  `readiness_check_status` gauge, and the pod keeps its traffic.
- Account deletion itself stays specific to each provider behind `IdentityAccountDeleter`. Clerk and
  WorkOS use an API key there, which is a `LiveSecret` and not a `ClientAuth`.

The variants carry the names from the OAuth registry and not the names of vendors, because a method
works with every provider that lists it. A variant for each vendor would have repeated the same code.

## Enforced by
- `each_method_sends_exactly_these_bytes`, `the_method_must_be_in_the_discovery_document`,
  `a_rotated_secret_is_reread_and_sent_once_more`, `an_unchanged_secret_is_not_sent_again` and
  `no_credential_reaches_a_log_an_error_or_debug_output` in
  `rust/crates/baukit-auth/tests/client_auth.rs`. Gate step `rust-tests`, as for the next two.
- `both_secret_methods_work_and_survive_a_rotation_in_the_realm` in
  `rust/crates/baukit-auth/tests/keycloak_client_auth.rs` runs against a real Keycloak.
- `startup_fails_when_the_idp_does_not_list_the_client_auth_method` in
  `rust/crates/baukit-auth/src/browser_session/idp_tests.rs`, and
  `the_probe_fails_when_keycloak_does_not_list_the_client_auth_method` in
  `rust/crates/baukit-erasure/tests/keycloak_http.rs`.
- `memory_refused_credential_leaves_the_erasure_to_a_later_attempt` in
  `rust/crates/baukit-erasure/tests/operator_requeue.rs`, and the Kani proof
  `deletion_outcome_ok_only_for_2xx_or_missing_404` in `rust/crates/baukit-erasure/src/kernel.rs`.
- `a_refused_credential_stops_the_start_and_not_a_ready_process` in the generated
  `backend/tests/identity_readiness.rs`. The generated-fixture gate runs it.
- The platform e2e suite `deploy/platform/e2e/tests/keycloak-client-assertion` signs a client in with a
  ServiceAccount token.

## Consequences
A product changes its method in configuration. With a provider that trusts the cluster, the OAuth client
needs no stored secret. The token file is still a credential. Whoever copies it can use it until it
expires.

The retry helps only when the new secret is already in the pod. Without two valid secrets at the provider
there is still a gap, and the [auth guide](../guide/auth.md#authenticate-to-the-provider-and-rotate-the-credential)
describes it for each provider. A refused OAuth client shows up in the logs. Only the deletion credential
also has a metric, because only its probe runs all the time.

A pod that starts while the provider refuses the deletion credential stays unready until the provider
accepts it, so a rollout in that gap waits while the old pods serve.

## History
- 2026-12-12: accepted. It replaced one client secret setting with a fixed method in each caller, and
  amended [ADR 0017](0017-identity-providers-and-bearer-verification.md) and
  [ADR 0019](0019-remote-mcp-only.md). The [migration page](../migrations/oauth-client-auth.md) lists
  the settings.
- 2026-12-12: a 401 for an API key became retryable, and a refused deletion credential stopped changing
  the readiness of a pod that was ready.
