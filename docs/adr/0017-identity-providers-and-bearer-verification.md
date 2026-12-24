# ADR 0017: Bearer tokens are verified by baukit-auth per provider profile, and Keycloak is for development only

## Status
Accepted, 2026-11-27. Amended 2026-12-23.

## Context
Products sign users in with Clerk, WorkOS or a standard OIDC issuer. Each issues tokens with different claims. Clerk session tokens carry no `aud` and set `azp` from the request origin. Keycloak access tokens list several audiences. One verifier with one rule set either rejects valid tokens or accepts tokens meant for another client.

Running Keycloak in production also means operating it: upgrades, realm migrations and an operator with large CRDs. No product needs that once Clerk and WorkOS cover production sign-in.

## Decision
`baukit-auth` verifies bearer tokens behind the `IdentityVerifier` port. `OidcVerifier` takes an `OidcConfig`. `ClerkVerifier`, `ClerkOAuthVerifier`, `ClerkMcpVerifier` and `WorkOsVerifier` in `providers.rs` wrap it with provider defaults. The token profile picks the client check in `verifier/claims.rs`:

- OIDC access tokens are checked against the audience. With `with_allowed_clients`, `azp` must be in that list. Without it, a token with several audiences needs a string `azp`, and a single-audience token needs none. Generated products set `auth.authorized_parties` in `config/local.toml`.
- Clerk tokens need an `azp` from the allowlist. `ClerkVerifier::allow_missing_authorized_party` accepts tokens without one, as native apps send. A token with a `client_id` claim or the header `typ: at+jwt` is an OAuth access token and fails, with or without `azp`. `ClerkOAuthVerifier` and `ClerkMcpVerifier` verify those. A machine-to-machine token, whose subject starts with `mch_`, fails too. A missing `sid` is fine, because tokens from Clerk JWT templates may have none.
- Clerk and WorkOS session tokens have no `aud` by default. One that has it fails unless `with_audiences` names an audience of the token, as RFC 7519 section 4.1.3 requires. `ClerkOAuthVerifier` and `ClerkMcpVerifier` accept any `aud`, because Clerk can write the requested resource there. `ClerkOAuthVerifier` accepts the OAuth clients of a list instead, so each of them must be dedicated to one resource. `ClerkMcpVerifier` accepts every client and requires scopes.
- ID tokens must name the client in `aud`, and a present `azp` must equal it.

Keycloak runs in the product compose stack, E2E and QA. `deploy/platform/keycloak` is an optional base for shared non-production clusters. Production has no Keycloak.

Where the backend is itself an OAuth client of the provider, [ADR 0040](0040-oauth-client-authentication.md) decides how it authenticates.

## Enforced by
- `profile_validation_matches_reference_table` (P-05, every combination) and `access_tokens_with_several_audiences_check_azp_only_with_an_allow_list` in `rust/crates/baukit-auth/src/verifier/claims_tests.rs`. Gate step `rust-tests`.
- `clerk_sessions_refuse_every_token_with_a_client_id`, `clerk_sessions_refuse_access_token_types_and_machine_subjects` and `sessions_with_an_audience_need_a_configured_one` in `rust/crates/baukit-auth/tests/token_profiles.rs`.
- `trusted_proxy_hops_are_accepted_outside_local_up_to_the_bound` and `rate_limit_defaults_ignore_forwarded_for_and_bucket_ipv6_by_64` in `rust/crates/baukit-config/src/tests.rs` pin the proxy default.
- Nothing checks that production overlays carry no Keycloak. A test in `platform-validate` that rejects the `keycloak` base under a production overlay would.

## Consequences
Products choose a provider and get its claim rules. A multi-audience OIDC product must list its clients to restrict `azp`. Products that want a self-hosted IdP in production run it themselves.

## History
- 2026-10-03, `c962ca19`: access-token client restrictions made opt-in.
- 2026-11-05, `8c01a4bb`: the production Keycloak base, its CRDs and realm jobs were removed. Production signs in with Clerk or WorkOS.
- 2026-11-07, `273da59d`: Clerk tokens without `azp` rejected unless opted in.
- 2026-11-21, `3ab09ce0`: an optional Keycloak base returned for shared non-production clusters.
- 2026-11-25, `fe8a82c2`: multi-audience access tokens required an `azp` equal to the configured client ID. F-25 reverted this on 2026-11-26 in `bfb8781b`, because Keycloak's default `aud: ["app-backend", "account"]` failed without an allowlist. `e45d5b59` kept the rule that such tokens carry a string `azp`.
- 2026-11-25, `3ee7df1f`: the `trusted_proxy_hops` default in `baukit_config::RateLimitConfig` went from 1 to 0, so `X-Forwarded-For` is ignored until a deployment states its proxy count.
- 2026-12-12, `264f10a06`: the OAuth client code for browser sessions and Keycloak account deletion moved to one `ClientAuth` type. Bearer verification did not change.
- 2026-12-14: the Clerk session profile refuses OAuth access tokens and machine tokens. Before, one without `azp` passed as a session in a product that set `allow_missing_authorized_party`.
- 2026-12-14: the Clerk and WorkOS session profiles refuse a token with an `aud` that no configured audience matches. Before, they ignored `aud` without `with_audiences`.
- 2026-12-23: `ClerkOAuthVerifier` takes a list of OAuth clients. Before, it took one, so a second service with a client of its own got `401`.
