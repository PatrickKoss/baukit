use super::hub::{HubError, classify};
use baukit_auth::client_auth::{OAuthClient, OAuthClientError};
use baukit_config::{LiveSecret, Secret};
use baukit_resilience::{
    CacheRead, Clock, Freshness, StaleCache, StaleCacheError, StalePolicy, SystemClock,
};
use serde::Deserialize;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use url::Url;

/// Tokens are replaced this long before `expires_in` elapses, or at half their
/// lifetime when that is shorter.
pub const TOKEN_REFRESH_MARGIN: Duration = Duration::from_secs(30);
/// Minimum gap between token requests after a failed one.
pub const TOKEN_FAILURE_COOLDOWN: Duration = Duration::from_secs(5);
/// Upper bound for a token's `expires_in`, and the cache's fresh window.
const MAX_TOKEN_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

struct CachedToken {
    value: Secret<String>,
    refresh_at: Instant,
    expires_at: Instant,
}
impl CachedToken {
    fn needs_refresh(&self, now: Instant) -> bool {
        now >= self.refresh_at
    }
    fn usable(&self, now: Instant) -> bool {
        now < self.expires_at
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    token_type: String,
    expires_in: u64,
}

type TokenCache<K> = StaleCache<Arc<CachedToken>, Arc<K>>;

pub(super) struct TokenClient<K> {
    oauth: OAuthClient,
    token_url: Url,
    cache: TokenCache<K>,
    clock: Arc<K>,
}

/// The bearer of hub requests: a service token, or tokens from the `client_credentials` grant.
/// Clones share the token cache.
pub(super) enum HubCredentials<K = SystemClock> {
    ServiceToken(LiveSecret),
    ClientCredentials(Arc<TokenClient<K>>),
}
impl<K> Clone for HubCredentials<K> {
    fn clone(&self) -> Self {
        match self {
            Self::ServiceToken(token) => Self::ServiceToken(token.clone()),
            Self::ClientCredentials(client) => Self::ClientCredentials(Arc::clone(client)),
        }
    }
}
impl<K: Clock> HubCredentials<K> {
    pub(super) const fn service_token(token: LiveSecret) -> Self {
        Self::ServiceToken(token)
    }
    pub(super) fn client_credentials(oauth: OAuthClient, token_url: Url, clock: Arc<K>) -> Self {
        let policy = StalePolicy::new(MAX_TOKEN_LIFETIME, Duration::ZERO, TOKEN_FAILURE_COOLDOWN);
        Self::ClientCredentials(Arc::new(TokenClient {
            oauth,
            token_url,
            cache: StaleCache::with_clock(policy, Arc::clone(&clock)),
            clock,
        }))
    }
    pub(super) const fn refreshes(&self) -> bool {
        matches!(self, Self::ClientCredentials(_))
    }
    pub(super) async fn token(&self) -> Result<Secret<String>, HubError> {
        match self {
            Self::ServiceToken(token) => Ok(Secret::new(token.current().expose().to_owned())),
            Self::ClientCredentials(client) => client.token().await,
        }
    }
    /// A new token after the API refused `rejected`. Concurrent callers share
    /// one token request. Within the cooldown after the last token request the
    /// cached token is `rejected` itself, so the call is not repeated.
    pub(super) async fn refreshed_token(
        &self,
        rejected: &Secret<String>,
    ) -> Result<Secret<String>, HubError> {
        let Self::ClientCredentials(client) = self else {
            return Err(HubError::Unauthorized);
        };
        let token = client.refresh().await?;
        if token.expose() == rejected.expose() {
            return Err(HubError::Unauthorized);
        }
        Ok(token)
    }
}

impl<K: Clock> TokenClient<K> {
    async fn token(&self) -> Result<Secret<String>, HubError> {
        let read = self
            .cache
            .get_or_refresh(|| self.fetch())
            .await
            .map_err(token_error)?;
        if !read.value.needs_refresh(self.clock.instant()) {
            return Ok(read.value.value.clone());
        }
        self.refresh().await
    }
    async fn refresh(&self) -> Result<Secret<String>, HubError> {
        let read = self
            .cache
            .force_refresh(|| self.fetch())
            .await
            .map_err(token_error)?;
        usable_token(&read, self.clock.instant())
    }
    async fn fetch(&self) -> Result<Arc<CachedToken>, HubError> {
        let requested_at = self.clock.instant();
        let response = self
            .oauth
            .post_form(&self.token_url, &[("grant_type", "client_credentials")])
            .await
            .map_err(|error| refusal(&error))?;
        let response: TokenResponse =
            serde_json::from_slice(response.body()).map_err(|_| HubError::InvalidResponse)?;
        if response.access_token.is_empty()
            || !response.token_type.eq_ignore_ascii_case("bearer")
            || response.expires_in == 0
        {
            return Err(HubError::InvalidResponse);
        }
        let lifetime = Duration::from_secs(response.expires_in).min(MAX_TOKEN_LIFETIME);
        let expires_at = requested_at
            .checked_add(lifetime)
            .ok_or(HubError::InvalidResponse)?;
        Ok(Arc::new(CachedToken {
            value: Secret::new(response.access_token),
            refresh_at: expires_at
                .checked_sub(TOKEN_REFRESH_MARGIN.min(lifetime / 2))
                .unwrap_or(requested_at),
            expires_at,
        }))
    }
}

/// A refused token request is a credential fault, whatever the status.
fn refusal(error: &OAuthClientError) -> HubError {
    let OAuthClientError::Request(error) = error else {
        return HubError::Unauthorized;
    };
    match classify(error) {
        HubError::Rejected { .. } => HubError::Unauthorized,
        other => other,
    }
}

/// A token that is fresh, or still valid while a refresh failed or cools down.
fn usable_token(
    read: &CacheRead<Arc<CachedToken>>,
    now: Instant,
) -> Result<Secret<String>, HubError> {
    let fetched = read.freshness == Freshness::Fetched && !read.refresh_failed;
    if fetched || read.value.usable(now) {
        return Ok(read.value.value.clone());
    }
    Err(HubError::Unavailable)
}

fn token_error(error: StaleCacheError<HubError>) -> HubError {
    match error {
        StaleCacheError::Fetch(error) => error,
        StaleCacheError::CoolingDown { retry_after } => HubError::CoolingDown { retry_after },
    }
}
