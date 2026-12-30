use std::{net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{ConnectInfo, DefaultBodyLimit, FromRequestParts, State, rejection::BytesRejection},
    http::{
        HeaderMap, HeaderName, HeaderValue, StatusCode,
        header::{CACHE_CONTROL, ORIGIN, SET_COOKIE, WWW_AUTHENTICATE},
        request::Parts,
    },
    middleware,
    response::{IntoResponse, Response},
    routing::post,
};
use baukit_audit::{AuditAction, AuditEvents, LoginMethod, NoAuditEvents, Outcome};
use baukit_credential_vault::managed::{ManagedKeyError, ManagedKeys, PostgresKeyRingStore};
use baukit_http::{ApiError, RetryClass};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use super::{
    config::{BrowserSessionConfig, BrowserSessionConfigError},
    connection_limits::ConnectionLimits,
    cookie::CookieSettings,
    idp::{IdentityProvider, IdpDiscoveryError, IdpError, OidcTokenClient},
    rate_limit::{
        BrowserSessionRateLimit, BrowserSessionRateLimiter, BrowserSessionRateLimits,
        RateLimitOutcome, RateLimitSubject,
    },
    return_page::{HOLD_BODY_LIMIT, HeldRoute, HoldRequest, ReturnKey, ReturnPage, ReturnPages},
    service::{
        Clock, Issued, PendingRotations, SessionError, SessionService, SessionSettings, SystemClock,
    },
    store::{PostgresSessionStore, SessionStore},
};

/// Reserved path prefix of the browser session routes.
pub const BROWSER_SESSION_PATH_PREFIX: &str = "/auth/session";

/// `Retry-After` for an IdP outage that carries no hint of its own, matching the API's
/// identity-unavailable answer.
const IDP_UNAVAILABLE_RETRY_AFTER: Duration = Duration::from_secs(5);

/// `Retry-After` while PostgreSQL or its pool cannot serve a session route.
const STORE_RETRY_AFTER: Duration = Duration::from_secs(5);

/// `Retry-After` for a request that found every turn taken.
const NO_TURN_RETRY_AFTER: Duration = Duration::from_secs(1);

/// Header every browser session request must carry with the value `1`.
pub const BROWSER_SESSION_HEADER: HeaderName = HeaderName::from_static("x-baukit-session");

/// Shared state of the browser session router.
///
/// `L` is the rate limiter. The other parameters default to the PostgreSQL
/// store, the discovered OIDC token client and the system clock.
pub struct BrowserSessionState<
    L,
    S = PostgresSessionStore,
    P = Arc<OidcTokenClient>,
    C = SystemClock,
    A = NoAuditEvents,
> {
    inner: Arc<StateInner<L, S, P, C>>,
    audit: Arc<A>,
}

impl<L, S, P, C, A> Clone for BrowserSessionState<L, S, P, C, A> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            audit: Arc::clone(&self.audit),
        }
    }
}

impl<L, S, P, C, A> BrowserSessionState<L, S, P, C, A> {
    /// The refreshes whose new token is not stored yet. A process that stops waits for them once
    /// it accepts no more requests, for as long as its drain allows.
    #[must_use]
    pub fn pending_rotations(&self) -> PendingRotations {
        self.inner.service.pending_rotations()
    }

    /// Records a `login` audit entry after each session the exchange route commits. A failed
    /// audit write answers 503 without a cookie; the stored session is never handed out.
    #[must_use]
    pub fn with_audit_events<B: AuditEvents>(self, audit: B) -> BrowserSessionState<L, S, P, C, B> {
        BrowserSessionState {
            inner: self.inner,
            audit: Arc::new(audit),
        }
    }
}

impl<L, S, P, C, A> BrowserSessionState<L, S, P, C, A> {
    /// Writes BffSessionFamily trace events for the refreshes this state
    /// serves. Without the `trace-validation` feature the trace is empty.
    ///
    /// # Errors
    ///
    /// Returns [`BrowserSessionError::SharedState`] when the state was cloned
    /// before; attach the trace right after building it.
    pub fn with_trace(mut self, trace: super::SessionTrace) -> Result<Self, BrowserSessionError> {
        let service = Arc::get_mut(&mut self.inner)
            .and_then(|inner| Arc::get_mut(&mut inner.service))
            .ok_or(BrowserSessionError::SharedState)?;
        #[cfg(feature = "trace-validation")]
        service.set_trace(trace);
        #[cfg(not(feature = "trace-validation"))]
        let _ = (service, trace);
        Ok(self)
    }
}

struct StateInner<L, S, P, C> {
    service: Arc<SessionService<S, P, C>>,
    cookie: CookieSettings,
    return_pages: ReturnPages,
    allowed_origins: Vec<String>,
    rate_limiter: L,
    rate_limits: BrowserSessionRateLimits,
}

impl<L, S, P, C: Clock, A: AuditEvents> BrowserSessionState<L, S, P, C, A> {
    async fn record_login(&self, subject: &str) -> Result<(), baukit_audit::AuditError> {
        let action = AuditAction::Login {
            account: subject,
            method: LoginMethod::Oidc,
            outcome: Outcome::Succeeded,
        };
        self.audit
            .record(action, self.inner.service.clock().now())
            .await
    }
}

impl<L, S, P, C, A> std::fmt::Debug for BrowserSessionState<L, S, P, C, A> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BrowserSessionState")
            .field("cookie", &self.inner.cookie.name())
            .field("allowed_origins", &self.inner.allowed_origins)
            .finish_non_exhaustive()
    }
}

/// Failure to build the browser session router. Startup must fail.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BrowserSessionError {
    /// The configuration is invalid for the HTTP options.
    #[error(transparent)]
    Config(#[from] BrowserSessionConfigError),
    /// IdP discovery failed.
    #[error(transparent)]
    Discovery(#[from] IdpDiscoveryError),
    /// [`BrowserSessionState::with_trace`] ran after the state was cloned.
    #[error("attach the session trace before the browser session state is cloned")]
    SharedState,
}

impl<L: BrowserSessionRateLimiter> BrowserSessionState<L> {
    /// Validates `config` against `http`, discovers the IdP and builds the state.
    ///
    /// `http` must be the options the product passes to `baukit_http::layers`,
    /// so the CSRF origin check uses the CORS allowlist. Startup fails when that
    /// allowlist is empty, `allow_credentials` is off, or any check in
    /// [`BrowserSessionConfig::validate`] fails.
    ///
    /// `keys` seal the tokens. Run a [`KeyRotation`](baukit_credential_vault::managed::KeyRotation)
    /// over [`BrowserSessionRows`](super::BrowserSessionRows) for their ring and start it before
    /// the router serves a request, because an empty ring stores no session.
    ///
    /// # Errors
    ///
    /// Returns [`BrowserSessionError::Config`] when [`BrowserSessionConfig::validate`]
    /// fails or the refresh limit is not below the pool's `max_connections`, and
    /// [`BrowserSessionError::Discovery`] when the IdP egress client
    /// cannot be built or the issuer's discovery fails.
    pub async fn discover(
        config: BrowserSessionConfig,
        http: &baukit_http::HttpOptions,
        pool: PgPool,
        keys: ManagedKeys<PostgresKeyRingStore>,
        rate_limiter: L,
    ) -> Result<Self, BrowserSessionError> {
        config.validate(http)?;
        let idp = OidcTokenClient::discover(&config).await?;
        Self::from_parts(
            config,
            http,
            PostgresSessionStore::new(pool, keys),
            idp,
            SystemClock,
            rate_limiter,
        )
    }
}

impl<L: BrowserSessionRateLimiter, S: SessionStore, P: IdentityProvider, C: Clock>
    BrowserSessionState<L, S, P, C>
{
    pub(crate) fn from_parts(
        config: BrowserSessionConfig,
        http: &baukit_http::HttpOptions,
        store: S,
        idp: P,
        clock: C,
        rate_limiter: L,
    ) -> Result<Self, BrowserSessionError> {
        let allowed_origins = config
            .validate(http)?
            .iter()
            .map(|origin| origin.origin().ascii_serialization())
            .collect();
        let rate_limits = config.rate_limits;
        let limits = ConnectionLimits::new(config.max_concurrent_refreshes, store.connections())?;
        let secure = !config.insecure_local_cookie;
        let cookie = CookieSettings::new(config.cookie_name(), secure);
        let return_cookie = CookieSettings::new(config.return_cookie_name(), secure);
        let settings = SessionSettings {
            redirect_uris: config.redirect_uris,
            idle_timeout: config.idle_timeout,
            absolute_timeout: config.absolute_timeout,
            idp_timeout: config.request_timeout,
        };
        Ok(Self {
            inner: Arc::new(StateInner {
                service: Arc::new(SessionService::new(settings, store, idp, clock, limits)),
                cookie,
                return_pages: ReturnPages::new(return_cookie),
                allowed_origins,
                rate_limiter,
                rate_limits,
            }),
            audit: Arc::new(NoAuditEvents),
        })
    }
}

/// Builds `POST /auth/session/{return,exchange,refresh,logout}`.
///
/// Merge the result into the product router. Every response carries
/// `Cache-Control: no-store`.
pub fn router<R, L, S, P, C, A>(state: BrowserSessionState<L, S, P, C, A>) -> Router<R>
where
    R: Clone + Send + Sync + 'static,
    L: BrowserSessionRateLimiter,
    S: SessionStore,
    P: IdentityProvider,
    C: Clock,
    A: AuditEvents + 'static,
{
    Router::new()
        .route(
            &format!("{BROWSER_SESSION_PATH_PREFIX}/return"),
            post(hold::<L, S, P, C, A>).layer(DefaultBodyLimit::max(HOLD_BODY_LIMIT)),
        )
        .route(
            &format!("{BROWSER_SESSION_PATH_PREFIX}/exchange"),
            post(exchange::<L, S, P, C, A>),
        )
        .route(
            &format!("{BROWSER_SESSION_PATH_PREFIX}/refresh"),
            post(refresh::<L, S, P, C, A>),
        )
        .route(
            &format!("{BROWSER_SESSION_PATH_PREFIX}/logout"),
            post(logout::<L, S, P, C, A>),
        )
        .layer(middleware::map_response(no_store))
        .with_state(state)
}

async fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The socket peer, when the server records `ConnectInfo`.
pub(crate) struct Peer(Option<SocketAddr>);

impl<S: Send + Sync> FromRequestParts<S> for Peer {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|info| info.0),
        ))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExchangeRequest {
    code: String,
    code_verifier: String,
    redirect_uri: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionResponse {
    access_token: String,
    expires_at: i64,
    expires_in: u64,
    subject: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    return_route: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LogoutResponse {
    end_session_url: String,
}

/// Keeps a page with a one-time code in an encrypted cookie. It needs no session and no store.
async fn hold<
    L: BrowserSessionRateLimiter,
    S: SessionStore,
    P: IdentityProvider,
    C: Clock,
    A: AuditEvents + 'static,
>(
    State(state): State<BrowserSessionState<L, S, P, C, A>>,
    Peer(peer): Peer,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    if let Some(response) = state.rejection(&headers, peer, None).await {
        return response;
    }
    let body = match body {
        Ok(body) => body,
        Err(rejection) if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return problem(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "The request body is too large.",
            );
        }
        Err(_) => return ApiError::bad_request("The request body is incomplete.").into_response(),
    };
    let request = match HoldRequest::parse(&body) {
        Ok(request) => request,
        Err(invalid) => return ApiError::bad_request(invalid.message()).into_response(),
    };
    let now = state.inner.service.clock().now();
    match state.inner.return_pages.hold(&request, now) {
        Ok(cookie) => (StatusCode::NO_CONTENT, [(SET_COOKIE, cookie)]).into_response(),
        Err(error) => ApiError::internal(error).into_response(),
    }
}

async fn exchange<
    L: BrowserSessionRateLimiter,
    S: SessionStore,
    P: IdentityProvider,
    C: Clock,
    A: AuditEvents + 'static,
>(
    State(state): State<BrowserSessionState<L, S, P, C, A>>,
    Peer(peer): Peer,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(response) = state.rejection(&headers, peer, None).await {
        return response;
    }
    let Ok(request) = serde_json::from_slice::<ExchangeRequest>(&body) else {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "The request body is invalid.",
        );
    };
    let previous = state.inner.cookie.read(&headers);
    let issued = state
        .inner
        .service
        .exchange(
            &request.code,
            &request.code_verifier,
            &request.redirect_uri,
            previous.as_ref(),
        )
        .await;
    if let Ok(issued) = &issued
        && let Err(error) = state.record_login(&issued.subject).await
    {
        return ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "audit_unavailable",
            "The sign-in could not be recorded. Retry later.",
        )
        .with_retry_after(retry_after_seconds(STORE_RETRY_AFTER))
        .with_cause(error)
        .into_response();
    }
    let page = match (&issued, ReturnKey::of_exchange(&body)) {
        (Ok(_), Some(key)) => {
            let now = state.inner.service.clock().now();
            state.inner.return_pages.find(&headers, &key, now)
        }
        _ => ReturnPage::Foreign,
    };
    match page {
        ReturnPage::Foreign => state.issued_response(issued, None),
        ReturnPage::Expired => state.with_cleared_return_page(state.issued_response(issued, None)),
        ReturnPage::Held(route) => {
            state.with_cleared_return_page(state.issued_response(issued, Some(&route)))
        }
    }
}

async fn refresh<
    L: BrowserSessionRateLimiter,
    S: SessionStore,
    P: IdentityProvider,
    C: Clock,
    A: AuditEvents + 'static,
>(
    State(state): State<BrowserSessionState<L, S, P, C, A>>,
    Peer(peer): Peer,
    headers: HeaderMap,
) -> Response {
    let arrived = state.inner.service.clock().instant();
    let credential = state.inner.cookie.read(&headers);
    let session_id = credential
        .as_ref()
        .map(|credential| credential.id.simple().to_string());
    if let Some(response) = state.rejection(&headers, peer, session_id.as_deref()).await {
        return response;
    }
    let Some(credential) = credential else {
        return session_expired();
    };
    let issued = state.inner.service.refresh(&credential, arrived).await;
    state.issued_response(issued, None)
}

async fn logout<
    L: BrowserSessionRateLimiter,
    S: SessionStore,
    P: IdentityProvider,
    C: Clock,
    A: AuditEvents + 'static,
>(
    State(state): State<BrowserSessionState<L, S, P, C, A>>,
    Peer(peer): Peer,
    headers: HeaderMap,
) -> Response {
    if let Some(response) = state.rejection(&headers, peer, None).await {
        return response;
    }
    let credential = state.inner.cookie.read(&headers);
    let outcome = state.inner.service.logout(credential.as_ref()).await;
    let response = match outcome {
        Ok(Some(end_session_url)) => Json(LogoutResponse { end_session_url }).into_response(),
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => return state.error_response(error),
    };
    state.with_cleared_return_page(state.with_cleared_cookie(response))
}

impl<L: BrowserSessionRateLimiter, S: SessionStore, P: IdentityProvider, C: Clock, A>
    BrowserSessionState<L, S, P, C, A>
{
    /// Returns the response refusing the request, or `None` when it may proceed.
    async fn rejection(
        &self,
        headers: &HeaderMap,
        peer: Option<SocketAddr>,
        session_id: Option<&str>,
    ) -> Option<Response> {
        if !self.csrf_allows(headers) {
            return Some(problem(
                StatusCode::FORBIDDEN,
                "csrf_rejected",
                "The request did not come from an allowed origin.",
            ));
        }
        let ip = RateLimitSubject::ClientIp { headers, peer };
        if let Some(limited) = self.limited(self.inner.rate_limits.client_ip, ip).await {
            return Some(limited);
        }
        let session_id = session_id?;
        self.limited(
            self.inner.rate_limits.session_id,
            RateLimitSubject::SessionId(session_id),
        )
        .await
    }

    fn csrf_allows(&self, headers: &HeaderMap) -> bool {
        let marked = headers
            .get(BROWSER_SESSION_HEADER)
            .is_some_and(|value| value.as_bytes() == b"1");
        let allowed_origin = headers
            .get(ORIGIN)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|origin| {
                self.inner
                    .allowed_origins
                    .iter()
                    .any(|allowed| allowed == origin)
            });
        marked && allowed_origin
    }

    async fn limited(
        &self,
        limit: BrowserSessionRateLimit,
        subject: RateLimitSubject<'_>,
    ) -> Option<Response> {
        match self.inner.rate_limiter.check(limit, subject).await {
            RateLimitOutcome::Allowed => None,
            RateLimitOutcome::Limited { retry_after } => {
                let error = ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "rate_limited",
                    "Too many session requests.",
                );
                Some(
                    error
                        .with_retry_after(retry_after_seconds(retry_after))
                        .into_response(),
                )
            }
            RateLimitOutcome::Unavailable { retry_after } => {
                Some(ApiError::unavailable(retry_after).into_response())
            }
        }
    }

    fn issued_response(
        &self,
        issued: Result<Issued, SessionError>,
        return_route: Option<&HeldRoute>,
    ) -> Response {
        let issued = match issued {
            Ok(issued) => issued,
            Err(error) => return self.error_response(error),
        };
        let body = SessionResponse {
            access_token: issued.access_token.to_string(),
            expires_at: issued.expires_at.as_millisecond(),
            expires_in: issued.expires_in.as_secs(),
            subject: issued.subject,
            return_route: return_route.map(|route| route.as_str().to_owned()),
        };
        let mut response = Json(body).into_response();
        if let Some((credential, max_age)) = &issued.cookie {
            let Some(cookie) = self.inner.cookie.set(credential, *max_age) else {
                return problem(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "The session cookie could not be built.",
                );
            };
            response.headers_mut().insert(SET_COOKIE, cookie);
        }
        response
    }

    fn with_cleared_cookie(&self, mut response: Response) -> Response {
        if let Some(cookie) = self.inner.cookie.clear() {
            response.headers_mut().append(SET_COOKIE, cookie);
        }
        response
    }

    /// Clears the return cookie with a successful answer only, so that a new try can use the page.
    fn with_cleared_return_page(&self, mut response: Response) -> Response {
        if response.status().is_success()
            && let Some(cookie) = self.inner.return_pages.clear()
        {
            response.headers_mut().append(SET_COOKIE, cookie);
        }
        response
    }

    fn error_response(&self, error: SessionError) -> Response {
        match error {
            SessionError::SessionExpired => session_expired(),
            SessionError::ProfileErased => unauthorized(
                "profile_erased",
                "The profile of this browser session was erased.",
            ),
            SessionError::InvalidGrant => problem(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "The authorization grant was rejected.",
            ),
            SessionError::IdpUnavailable(ref source) => {
                tracing::warn!(error = %error, "browser session IdP call failed");
                ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "idp_unavailable",
                    "The identity provider is unavailable. Retry later.",
                )
                .with_retry_after(retry_after_seconds(idp_retry_after(source)))
                .into_response()
            }
            SessionError::NoTurn | SessionError::RotationPending => {
                tracing::warn!(error = %error, "browser session request has to wait");
                ApiError::unavailable(NO_TURN_RETRY_AFTER).into_response()
            }
            SessionError::InvalidIdpResponse(_) => {
                tracing::warn!(error = %error, "browser session IdP response failed verification");
                problem(
                    StatusCode::BAD_GATEWAY,
                    "idp_invalid_response",
                    "The identity provider returned an invalid response.",
                )
            }
            SessionError::Store(_)
            | SessionError::Reservation(_)
            | SessionError::StoreTimedOut
            | SessionError::Keys(ManagedKeyError::Storage(_)) => {
                ApiError::unavailable(STORE_RETRY_AFTER)
                    .with_cause(error)
                    .into_response()
            }
            SessionError::Crypto(_) | SessionError::Keys(_) | SessionError::Interrupted => {
                ApiError::internal(error).into_response()
            }
        }
    }
}

fn session_expired() -> Response {
    unauthorized("session_expired", "The browser session has expired.")
}

fn unauthorized(code: &'static str, message: &'static str) -> Response {
    ApiError::new(StatusCode::UNAUTHORIZED, code, message)
        .with_header(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"))
        .into_response()
}

fn idp_retry_after(error: &IdpError) -> Duration {
    match error {
        IdpError::Unavailable(egress) => match egress.retry_class() {
            RetryClass::RetryAfter(delay) => delay,
            _ => IDP_UNAVAILABLE_RETRY_AFTER,
        },
        _ => IDP_UNAVAILABLE_RETRY_AFTER,
    }
}

fn retry_after_seconds(delay: Duration) -> u64 {
    let whole = delay.as_secs();
    let rounded = if delay.subsec_nanos() > 0 {
        whole.saturating_add(1)
    } else {
        whole
    };
    rounded.max(1)
}

fn problem(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    ApiError::new(status, code, message).into_response()
}

#[cfg(test)]
mod retry_after_tests {
    use std::time::Duration;

    use baukit_egress::EgressError;

    use super::{IDP_UNAVAILABLE_RETRY_AFTER, IdpError, idp_retry_after, retry_after_seconds};

    #[test]
    fn an_open_circuit_sends_its_own_delay_and_other_outages_the_default() {
        let open = IdpError::Unavailable(EgressError::CircuitOpen {
            retry_after: Duration::from_millis(41_200),
        });
        assert_eq!(retry_after_seconds(idp_retry_after(&open)), 42);
        let down = IdpError::Unavailable(EgressError::Timeout);
        assert_eq!(idp_retry_after(&down), IDP_UNAVAILABLE_RETRY_AFTER);
        assert_eq!(retry_after_seconds(Duration::ZERO), 1);
    }
}
