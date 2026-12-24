//! Renews the access tokens of connected providers without losing a connection.
//!
//! Many providers accept a refresh token once. A second request with it, or an answer that nobody
//! stored, then costs the owner the connection. [`TokenRenewals`] takes care of four things:
//!
//! - One renewal per connection runs at a time, over all instances. The others take its tokens.
//! - A renewal runs in a task of its own. A job that is dropped at its timeout, after its lease or
//!   at shutdown does not end it, and [`PendingRenewals::stored`] waits for it before the pool closes.
//! - After the provider answered, only the database write is repeated.
//! - The write replaces the tokens that the renewal read and no others. A removed connection stays
//!   removed, and newer tokens stay.
//!
//! The product implements [`TokenProvider`] for each provider and sends the request through
//! `baukit-egress`. `models/ProviderGrant` is the model of the protocol.
//!
//! # A lost answer
//!
//! A timeout, an unreadable answer or a killed process leaves open whether the provider used the
//! refresh token. The next renewal sends the same one again after a pause. Either the provider
//! accepts it, or it answers `invalid_grant` and the owner connects again. The pause starts at 30
//! seconds, doubles up to an hour, and is stored before the request, so it also holds after a
//! restart.
//!
//! # When a token is renewed
//!
//! [`TokenRenewals::current`] renews 5 minutes before the end of the access token, or in the last
//! quarter of its life when that is shorter. Without `expires_in` nothing tells the end, so only
//! [`TokenRenewals::renew_refused`] renews, after the provider answered an API call with 401.

mod answer;
mod error;
mod grant;
mod memory;
mod metrics;
#[cfg(feature = "postgres")]
pub mod postgres;
mod service;
mod store;
#[cfg(test)]
mod tests;

pub use answer::{ProviderTokens, RenewalFailure, read_token_answer};
pub use error::RenewalError;
pub use grant::{ACCESS_EXPIRES_AT, ACCESS_RENEW_AT, ACCESS_TOKEN, REFRESH_TOKEN, TokensDigest};
pub use memory::InMemoryRenewalStore;
pub use metrics::INTEGRATION_TOKEN_RENEWALS_TOTAL;
pub use service::{PendingRenewals, TokenProvider, TokenRenewals};
pub use store::{
    ClaimOutcome, EarlierRequests, RenewalClaim, RenewalEnd, RenewalRequest, RenewalStore,
    RenewalStoreError,
};
