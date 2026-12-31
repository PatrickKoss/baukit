//! Browser session backend-for-frontend from ADR 0006.
//!
//! The browser never holds a refresh token. It still runs the authorization
//! code flow with PKCE against the IdP, then posts the code and verifier to
//! `POST /auth/session/exchange`. The backend redeems them, stores the refresh
//! and ID tokens encrypted in `baukit_auth_browser_sessions`, and sets an
//! `HttpOnly`, `SameSite=Strict` cookie holding `<session id>.<secret>`. The
//! browser keeps only the short-lived access token in memory and gets a new
//! one from `POST /auth/session/refresh`, which rotates the cookie. A rotated
//! cookie works for 5 minutes while no newer one was used, because the browser
//! may not have received them. After that it revokes the whole family.
//! `POST /auth/session/logout` revokes the refresh token at the IdP and
//! returns the IdP's end-session URL when it has one.
//!
//! A page whose address holds a one-time code can open again after the sign-in. The browser posts
//! its route and a random `returnKey` to `POST /auth/session/return`, which encrypts the route into
//! a second `HttpOnly` cookie for 30 minutes and stores nothing. An exchange with the same
//! `returnKey` answers the route as `returnRoute` and clears that cookie, and so does a logout.
//!
//! Every route requires `X-Baukit-Session: 1` and an `Origin` from the CORS
//! allowlist. Rate limiting goes through [`BrowserSessionRateLimiter`].
//!
//! ```no_run
//! use axum::Router;
//! use baukit_auth::browser_session::{
//!     self, BrowserSessionConfig, BrowserSessionRateLimiter, BrowserSessionState,
//! };
//! use baukit_credential_vault::managed::{ManagedKeys, PostgresKeyRingStore};
//! use baukit_http::HttpOptions;
//! use sqlx::PgPool;
//!
//! # async fn example(
//! #     pool: PgPool,
//! #     keys: ManagedKeys<PostgresKeyRingStore>,
//! #     limiter: impl BrowserSessionRateLimiter,
//! # ) -> Result<(), Box<dyn std::error::Error>> {
//! let mut http = HttpOptions::default().with_allowed_origins(["https://app.example.com"])?;
//! http.allow_credentials = true;
//! let config = BrowserSessionConfig::new(
//!     "https://identity.example.com/realms/products",
//!     "orders-web",
//!     "orders-session",
//!     "https://api.example.com",
//! )?
//! .with_redirect_uris(["https://app.example.com/auth/callback"]);
//! let state = BrowserSessionState::discover(config, &http, pool, keys, limiter).await?;
//! let _app: Router = Router::new().merge(browser_session::router(state));
//! # Ok(())
//! # }
//! ```

mod config;
mod connection_limits;
mod cookie;
mod crypto;
mod idp;
#[cfg(test)]
mod idp_tests;
mod login_trace;
mod postgres_rows;
mod rate_limit;
#[cfg(test)]
mod redirect_tests;
mod return_page;
mod router;
mod service;
mod store;
mod trace;

#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzzing;
#[cfg(test)]
mod protocol_tests;
#[cfg(test)]
mod record_tests;
#[cfg(test)]
mod ring_tests;
#[cfg(test)]
mod tests;

pub use config::{BrowserSessionConfig, BrowserSessionConfigError};
pub use idp::IdpDiscoveryError;
pub use postgres_rows::BrowserSessionRows;
pub use rate_limit::{
    AUTH_SESSION_ID_LIMIT, AUTH_SESSION_IP_LIMIT, BrowserSessionRateLimit,
    BrowserSessionRateLimiter, BrowserSessionRateLimits, RateLimitOutcome, RateLimitSubject,
};
pub use router::{
    BROWSER_SESSION_HEADER, BROWSER_SESSION_PATH_PREFIX, BrowserSessionError, BrowserSessionState,
    router,
};
pub use service::PendingRotations;
pub(crate) use store::purges;
pub use store::{
    SessionErasureTarget, erase_profile_browser_sessions, erase_subject_browser_sessions,
    purge_browser_sessions,
};
pub use trace::{SessionTrace, SessionTraceError};

/// Reference PostgreSQL schema for `baukit_auth_browser_sessions`.
///
/// Copy this SQL into a product migration; baukit-auth does not migrate on startup.
pub const POSTGRES_BROWSER_SESSIONS_MIGRATION_SQL: &str =
    include_str!("../../migrations/0002_baukit_auth_browser_sessions.sql");

/// Adds the vault v2 `record_id` column. Copy it after
/// [`POSTGRES_BROWSER_SESSIONS_MIGRATION_SQL`].
pub const POSTGRES_BROWSER_SESSION_RECORD_IDS_MIGRATION_SQL: &str =
    include_str!("../../migrations/0003_baukit_auth_browser_session_record_ids.sql");

/// Adds the managed data key to each row and drops the tokens of ended rows. Copy it after
/// [`POSTGRES_BROWSER_SESSION_RECORD_IDS_MIGRATION_SQL`] and after the data key table of
/// baukit-credential-vault.
pub const POSTGRES_BROWSER_SESSION_DATA_KEYS_MIGRATION_SQL: &str =
    include_str!("../../migrations/0004_baukit_auth_browser_session_data_keys.sql");

/// Validates the constraints of [`POSTGRES_BROWSER_SESSION_DATA_KEYS_MIGRATION_SQL`].
pub const POSTGRES_BROWSER_SESSION_DATA_KEYS_VALIDATE_MIGRATION_SQL: &str =
    include_str!("../../migrations/0005_baukit_auth_browser_session_data_keys_validate.sql");

/// Creates the index of the rows of each data key, outside a transaction.
pub const POSTGRES_BROWSER_SESSION_DATA_KEY_INDEX_MIGRATION_SQL: &str =
    include_str!("../../migrations/0006_baukit_auth_browser_session_data_key_index.sql");

/// Creates `baukit_auth_erased_sessions`, which [`erase_profile_browser_sessions`] writes and every
/// refresh with an ended session reads. Copy it after [`POSTGRES_BROWSER_SESSIONS_MIGRATION_SQL`].
pub const POSTGRES_ERASED_SESSIONS_MIGRATION_SQL: &str =
    include_str!("../../migrations/0011_baukit_auth_erased_sessions.sql");
