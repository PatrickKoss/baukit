//! Provider-neutral OIDC access-token verification for Baukit services.
//!
//! [`OidcVerifier`] discovers an issuer's JWKS endpoint, validates signed JWTs,
//! and maps only configured identity fields into [`Principal`]. [`ClerkVerifier`]
//! and [`WorkOsVerifier`] add the provider-specific claim checks used by their
//! session tokens without exposing those claims to product handlers.
//! [`establish_principal`] verifies a presented bearer credential before inner
//! middleware runs. Axum handlers can then extract `Principal` without a second
//! verification. Provider-specific claims remain private to the verifier.
//!
//! ```no_run
//! use axum::{Router, routing::get};
//! use baukit_auth::{AuthState, OidcConfig, OidcVerifier, Principal};
//! use baukit_openapi::OpenApiMetadata;
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let config = OidcConfig::keycloak(
//!     "https://identity.example.com",
//!     "products",
//!     "orders-api",
//! )?;
//! let auth = AuthState::new(OidcVerifier::discover(config).await?);
//! async fn me(principal: Principal) -> String {
//!     principal.subject().to_owned()
//! }
//! let _app: Router = Router::new().route("/me", get(me)).with_state(auth);
//! let _metadata = OpenApiMetadata::new("Orders", "1.0.0", "Orders API").bearer_auth();
//! # Ok(())
//! # }
//! ```
//!
//! # Permissions
//!
//! [`access`] holds the permissions of API tokens and agents, and the table that says who may use
//! each route. [`ask_first`] names those for which an agent asks the user each time, and
//! [`pending_action`] stores what it asked. [`chosen_objects`] limits a credential to objects that the user
//! chose.
//!
//! # Personal access tokens
//!
//! Interactive OIDC logins do not work for a CLI, a cron job, or an MCP server
//! talking to the same API. Those callers need a long-lived credential the user
//! creates once and can revoke later. [`ApiTokenService`] issues one as a
//! marker plus 32 base62 characters, stores only its SHA-256 digest, and
//! verifies presented tokens in constant time against that digest.
//!
//! Storage sits behind the [`ApiTokenStore`] port. The optional
//! `sqlx-postgres` feature adds a PostgreSQL adapter and a reference migration,
//! [`POSTGRES_API_TOKENS_MIGRATION_SQL`]; the product still owns the ownership
//! join. Every token carries permissions, stored in the same write as the
//! digest, and expires after at most [`MAX_API_TOKEN_LIFETIME`]. Wrapping the OIDC verifier in [`ApiTokenVerifier`]
//! makes one bearer header serve both credential kinds. The [`Principal`]
//! extractor exposes verified token metadata through [`Principal::api_token`]
//! and the grants through [`Principal::grants`]. Adapters return
//! [`ApiTokenStoreError`], which separates private internal failures from safe
//! structured [`ApiTokenPolicyRejection`] values.
//!
//! ```
//! use std::sync::Arc;
//!
//! use baukit_auth::{
//!     ApiTokenFormat, ApiTokenService, ApiTokenStore, ApiTokenVerifier, AuthState,
//!     IdentityVerifier, NewApiToken,
//! };
//! use jiff::{SignedDuration, Timestamp};
//! use uuid::Uuid;
//!
//! # async fn example(
//! #     store: Arc<impl ApiTokenStore>,
//! #     oidc: impl IdentityVerifier,
//! #     owner_id: Uuid,
//! # ) -> Result<(), Box<dyn std::error::Error>> {
//! let tokens = ApiTokenService::with_format(store, ApiTokenFormat::new("acme_")?);
//!
//! // Return the secret in the creation response; it cannot be recovered later.
//! let expires_at = Timestamp::now() + SignedDuration::from_hours(90 * 24);
//! let request = NewApiToken::new("CI deploy", ["builds:write"], expires_at);
//! let issued = tokens.issue(owner_id, request).await?;
//! assert!(issued.secret.starts_with("acme_"));
//!
//! let _auth = AuthState::new(ApiTokenVerifier::new(tokens, oidc));
//! # Ok(())
//! # }
//! ```

#![deny(missing_docs)]

pub mod access;
mod api_token;
pub mod ask_first;
mod authorized_party;
mod axum_integration;
#[cfg(feature = "browser-session")]
pub mod browser_session;
pub mod chosen_objects;
#[cfg(feature = "client-auth")]
pub mod client_auth;
pub mod client_grant;
mod config;
pub mod credential_usage;
mod decision_metrics;
mod failure_log;
mod kernels;
mod key_flight;
pub mod key_set_cache;
mod oidc_http;
pub mod pending_action;
#[cfg(feature = "sqlx-postgres")]
mod postgres;
mod provider_verifier;
mod providers;
mod secret;
mod startup;
#[cfg(feature = "sqlx-postgres")]
mod store_audit;
#[cfg(test)]
mod test_discovery;
mod verifier;

pub use api_token::{
    ApiToken, ApiTokenAuditAccount, ApiTokenError, ApiTokenFormat, ApiTokenFormatError,
    ApiTokenPolicyRejection, ApiTokenPolicyRejectionError, ApiTokenRecord, ApiTokenService,
    ApiTokenStore, ApiTokenStoreError, ApiTokenVerifier, DEFAULT_API_TOKEN_MARKER,
    GeneratedApiToken, IssuedApiToken, MAX_API_TOKEN_GRANTS, MAX_API_TOKEN_LIFETIME,
    MAX_API_TOKEN_NAME_LENGTH, MAX_LISTED_API_TOKENS, NewApiToken, OwnerIdIsSubject,
    PreparedApiToken, StoredApiToken, hash_api_token,
};
pub use axum_integration::{AuthRejection, AuthState, HasAuthState, establish_principal};
pub use baukit_openapi::{BEARER_AUTH_SCHEME, OpenApiMetadata};
pub use config::{
    CLERK_SIGN_IN_TIME_CLAIM, OidcConfig, OidcConfigError, PrincipalClaimMapping, SigningAlgorithm,
};
pub use decision_metrics::AUTH_DECISIONS_TOTAL;
pub use failure_log::VerificationFailureLog;
pub use key_set_cache::{KeyLookupError, KeySet, KeySetCache, KeySource};
#[cfg(feature = "sqlx-postgres")]
pub use postgres::{
    PostgresApiTokenStore, erase_owner_api_tokens, insert_api_token, purge_inactive_api_tokens,
    purges,
};
pub use provider_verifier::ProviderVerifier;
pub use providers::{
    ClerkMcpVerifier, ClerkOAuthVerifier, ClerkVerifier, ProviderVerifierError, WorkOsVerifier,
};
pub use secret::constant_time_eq;
pub use verifier::{
    DynIdentityVerifier, IdentityVerifier, IssuerVerifier, MultiIssuerError, MultiIssuerVerifier,
    OidcVerifier, Principal, ProfileClaim, VerificationError,
};

/// Reference PostgreSQL schema for the `sqlx-postgres` feature's `PostgresApiTokenStore`.
///
/// Copy this SQL into a product migration; do not execute it dynamically during
/// application startup. Then add the product's owner foreign key with
/// `ON DELETE CASCADE`, as the file's header describes.
///
/// Without this key, a token created by a request that ends after the erasure
/// stays in the table. Without the key, call `insert_api_token` on the connection
/// of a `baukit_erasure::begin_fenced_write` transaction.
pub const POSTGRES_API_TOKENS_MIGRATION_SQL: &str =
    include_str!("../migrations/0001_baukit_auth_api_tokens.sql");

// Compiles the README's examples so they cannot drift from the API.
#[doc = include_str!("../README.md")]
#[cfg(doctest)]
struct ReadmeDoctests;
