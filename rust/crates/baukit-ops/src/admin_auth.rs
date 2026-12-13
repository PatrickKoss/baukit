//! Bearer-token check shared by the operator routes of the operations listener.

use axum::http::{HeaderMap, header::AUTHORIZATION};
use baukit_config::LiveSecret;
use subtle::ConstantTimeEq as _;

const BEARER_PREFIX: &str = "Bearer ";

/// Whether `headers` carry `Authorization: Bearer <token>` with the current value of `expected`.
/// An empty token matches nothing.
pub(crate) fn bearer_matches(headers: &HeaderMap, expected: &LiveSecret) -> bool {
    let Some(presented) = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix(BEARER_PREFIX))
    else {
        return false;
    };
    let current = expected.current();
    let expected = current.expose().as_bytes();
    !expected.is_empty() && bool::from(presented.as_bytes().ct_eq(expected))
}
