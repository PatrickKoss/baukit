use std::{io::ErrorKind, path::PathBuf};

use axum::http::{StatusCode, header::InvalidHeaderValue};
use baukit_core::clock::Timestamp;
use baukit_egress::EgressError;
use serde::Deserialize;

/// The client credential or its configuration cannot be used. No message contains a credential.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ClientAuthError {
    /// The client identifier is empty.
    #[error("the OAuth client id is empty")]
    EmptyClientId,
    /// The egress client drops error bodies, so `invalid_client` cannot be recognized.
    #[error("the egress client of an OAuth client needs an error body limit")]
    ErrorBodiesDisabled,
    /// The request needs a client that proves its identity, and the method is `none`.
    #[error("the client authentication method none does not prove the client's identity")]
    PublicClient,
    /// The client secret is empty.
    #[error("the OAuth client secret is empty")]
    EmptySecret,
    /// The authorization server does not list the configured method.
    #[error(
        "the authorization server does not support the client authentication method {method}: \
         its discovery document does not list {required}"
    )]
    UnsupportedMethod {
        /// The configured method.
        method: &'static str,
        /// The name that the discovery document would have to list.
        required: &'static str,
    },
    /// The assertion file could not be read.
    #[error("could not read the client assertion file {}: {kind}", path.display())]
    AssertionFile {
        /// The configured path.
        path: PathBuf,
        /// Kind of the I/O error.
        kind: ErrorKind,
    },
    /// The assertion file does not hold a JWT with an `exp` claim.
    #[error("the client assertion file {} does not hold a JWT with an expiry", path.display())]
    MalformedAssertion {
        /// The configured path.
        path: PathBuf,
    },
    /// The assertion has expired. It was not sent.
    #[error("the client assertion in {} expired at {expired_at}", path.display())]
    AssertionExpired {
        /// The configured path.
        path: PathBuf,
        /// The `exp` claim.
        expired_at: Timestamp,
    },
    /// The credentials do not fit into a header.
    #[error("the client credentials do not form a valid header")]
    Header(#[source] InvalidHeaderValue),
}

/// Why an authenticated request to an authorization server failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OAuthClientError {
    /// The client's own configuration is at fault. Nothing was sent.
    #[error("the OAuth client credential cannot be used")]
    Credential(#[from] ClientAuthError),
    /// The server answered `invalid_client`, or 401 with `unauthorized_client`. Either the
    /// credential is wrong, or the server does not accept the method for this client.
    ///
    /// The token endpoint of Keycloak answers a wrong client secret with 401 and
    /// `unauthorized_client`. RFC 6749 (section 5.2) uses 401 only for a failed client
    /// authentication.
    #[error("the authorization server refused the OAuth client")]
    ClientRefused {
        /// The response status.
        status: StatusCode,
    },
    /// The server accepted the client and answered with another OAuth error.
    #[error("the authorization server rejected the request with {status}: {error:?}")]
    Rejected {
        /// The response status.
        status: StatusCode,
        /// The OAuth error code.
        error: OAuthErrorCode,
    },
    /// The request got no answer, or an answer that is not an OAuth error.
    #[error("the request to the authorization server failed")]
    Request(#[source] EgressError),
}

/// An OAuth error code that does not mean a refused client (RFC 6749, section 5.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OAuthErrorCode {
    /// `invalid_request`.
    InvalidRequest,
    /// `invalid_grant`.
    InvalidGrant,
    /// `unauthorized_client` with status 400: the client may not use this grant.
    UnauthorizedClient,
    /// `unsupported_grant_type`.
    UnsupportedGrantType,
    /// `invalid_scope`.
    InvalidScope,
    /// A code that RFC 6749 does not define.
    Other,
}

impl OAuthErrorCode {
    fn parse(code: &str) -> Self {
        match code {
            "invalid_request" => Self::InvalidRequest,
            "invalid_grant" => Self::InvalidGrant,
            "unauthorized_client" => Self::UnauthorizedClient,
            "unsupported_grant_type" => Self::UnsupportedGrantType,
            "invalid_scope" => Self::InvalidScope,
            _ => Self::Other,
        }
    }
}

fn refuses_client(status: StatusCode, code: &str) -> bool {
    match code {
        "invalid_client" => true,
        "unauthorized_client" => status == StatusCode::UNAUTHORIZED,
        _ => false,
    }
}

impl From<EgressError> for OAuthClientError {
    fn from(failed: EgressError) -> Self {
        #[derive(Deserialize)]
        struct OAuthErrorBody {
            error: String,
        }
        let EgressError::Status {
            status: status @ (StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED),
            body: Some(body),
            ..
        } = &failed
        else {
            return Self::Request(failed);
        };
        let status = *status;
        match serde_json::from_slice::<OAuthErrorBody>(body.bytes()) {
            Ok(OAuthErrorBody { error }) if refuses_client(status, &error) => {
                Self::ClientRefused { status }
            }
            Ok(OAuthErrorBody { error }) => Self::Rejected {
                status,
                error: OAuthErrorCode::parse(&error),
            },
            Err(_) => Self::Request(failed),
        }
    }
}
