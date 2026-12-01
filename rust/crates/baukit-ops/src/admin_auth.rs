//! Bearer-token check shared by the operator routes of the operations listener.

use axum::http::{HeaderMap, header::AUTHORIZATION};
use baukit_config::Secret;
use subtle::ConstantTimeEq as _;

const BEARER_PREFIX: &str = "Bearer ";

/// Whether `headers` carry `Authorization: Bearer <expected>`. An empty token matches nothing.
pub(crate) fn bearer_matches(headers: &HeaderMap, expected: &Secret<String>) -> bool {
    let Some(presented) = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix(BEARER_PREFIX))
    else {
        return false;
    };
    let expected = expected.expose().as_bytes();
    !expected.is_empty() && bool::from(presented.as_bytes().ct_eq(expected))
}
