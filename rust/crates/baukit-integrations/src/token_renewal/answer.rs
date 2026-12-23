//! What a token endpoint answers, and what the answer means for the connection.

use std::time::Duration;

use serde::{Deserialize, de::IgnoredAny};
use zeroize::Zeroizing;

/// The longest lifetime this crate believes. A longer `expires_in` counts as this one.
const MAX_LIFETIME: Duration = Duration::from_secs(400 * 24 * 60 * 60);

/// The tokens of a token endpoint. It has no `Debug`, and the memory is overwritten on drop.
#[derive(Clone)]
pub struct ProviderTokens {
    pub(super) access: Zeroizing<String>,
    pub(super) refresh: Option<Zeroizing<String>>,
    pub(super) lifetime: Option<Duration>,
}

impl ProviderTokens {
    /// An access token whose lifetime the provider did not say, without a refresh token.
    #[must_use]
    pub fn new(access_token: impl Into<String>) -> Self {
        Self {
            access: Zeroizing::new(access_token.into()),
            refresh: None,
            lifetime: None,
        }
    }

    /// Adds the refresh token. An empty one counts as none.
    #[must_use]
    pub fn with_refresh_token(mut self, refresh_token: impl Into<String>) -> Self {
        let token = Zeroizing::new(refresh_token.into());
        self.refresh = (!token.is_empty()).then_some(token);
        self
    }

    /// Adds the lifetime of the access token, the `expires_in` of the answer. Zero counts as none.
    #[must_use]
    pub fn with_lifetime(mut self, lifetime: Duration) -> Self {
        self.lifetime = (!lifetime.is_zero()).then_some(lifetime.min(MAX_LIFETIME));
        self
    }
}

/// Why a provider gave no new tokens.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum RenewalFailure {
    /// The provider answered `invalid_grant`: the refresh token is expired, revoked or used. Only
    /// the owner can connect again.
    #[error("the provider refused the refresh token")]
    Refused,
    /// The provider cannot answer now, or the request did not reach it.
    #[error("the provider cannot renew now")]
    TryLater {
        /// How long the provider asked to wait.
        retry_after: Option<Duration>,
    },
    /// The request went out and no answer arrived, so the provider may have used the refresh token.
    #[error("the answer of the provider was lost")]
    AnswerLost,
    /// The provider reported success with a body that holds no access token.
    #[error("the answer of the provider is unreadable")]
    Unreadable,
    /// The provider refused the request itself, for example the client secret. The operator has to
    /// change something, and connecting again would not help.
    #[error("the provider refused the request of this service")]
    Misconfigured,
}

#[derive(Deserialize)]
struct Failed {
    error: String,
}

#[derive(Deserialize)]
struct Granted {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<Seconds>,
}

/// Some providers send the seconds as text or with a fraction.
#[derive(Deserialize)]
#[serde(untagged)]
enum Seconds {
    Number(f64),
    Text(String),
    Unknown(IgnoredAny),
}

impl Seconds {
    fn lifetime(&self) -> Option<Duration> {
        let seconds = match self {
            Self::Number(seconds) => *seconds,
            Self::Text(seconds) => seconds.trim().parse().ok()?,
            Self::Unknown(_) => return None,
        };
        Duration::try_from_secs_f64(seconds).ok()
    }
}

/// Reads the answer of a token endpoint as [RFC 6749](https://www.rfc-editor.org/rfc/rfc6749#section-5)
/// defines it.
///
/// `retry_after` is the wait that the headers ask for, if any. An adapter whose provider has codes of
/// its own looks at those first and calls this for the rest.
///
/// | Answer | Result |
/// |---|---|
/// | 2xx with an access token, also next to an `error` | the tokens |
/// | otherwise `invalid_grant`, except with 408, 425, 429 and 5xx | [`RenewalFailure::Refused`] |
/// | 408, 425, 429, 5xx, `temporarily_unavailable`, `server_error`, `slow_down` | [`RenewalFailure::TryLater`] |
/// | 2xx with neither an access token nor an error code | [`RenewalFailure::Unreadable`] |
/// | everything else, such as `invalid_client`, `invalid_request` or a 403 | [`RenewalFailure::Misconfigured`] |
///
/// # Errors
///
/// The failure from the table.
pub fn read_token_answer(
    status: u16,
    retry_after: Option<Duration>,
    body: &[u8],
) -> Result<ProviderTokens, RenewalFailure> {
    if matches!(status, 408 | 425 | 429 | 500..) {
        return Err(RenewalFailure::TryLater { retry_after });
    }
    let succeeded = matches!(status, 200..=299);
    if succeeded && let Some(tokens) = granted(body) {
        return Ok(tokens);
    }
    let code =
        serde_json::from_slice(body).map_or_else(|_| String::new(), |Failed { error }| error);
    Err(match code.as_str() {
        "invalid_grant" => RenewalFailure::Refused,
        "temporarily_unavailable" | "server_error" | "slow_down" => {
            RenewalFailure::TryLater { retry_after }
        }
        "" if succeeded => RenewalFailure::Unreadable,
        _ => RenewalFailure::Misconfigured,
    })
}

fn granted(body: &[u8]) -> Option<ProviderTokens> {
    let granted: Granted = serde_json::from_slice(body).ok()?;
    if granted.access_token.is_empty() {
        return None;
    }
    let lifetime = granted.expires_in.and_then(|seconds| seconds.lifetime());
    Some(
        ProviderTokens::new(granted.access_token)
            .with_refresh_token(granted.refresh_token.unwrap_or_default())
            .with_lifetime(lifetime.unwrap_or_default()),
    )
}
