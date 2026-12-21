use std::{
    collections::BTreeMap,
    error::Error,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{
        Request, StatusCode,
        header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, ORIGIN, RETRY_AFTER, SET_COOKIE},
    },
    response::Response,
};
use base64::Engine as _;
use baukit_credential_vault::managed::{ManagedKeys, MemoryKeyRingStore, RowWriteError};
use baukit_egress::EgressError;
use baukit_http::HttpOptions;
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use tokio::sync::{Mutex, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};
use tower::ServiceExt as _;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::VerificationError;

use super::{
    AUTH_SESSION_ID_LIMIT, AUTH_SESSION_IP_LIMIT, BROWSER_SESSION_HEADER, BrowserSessionConfig,
    BrowserSessionConfigError, BrowserSessionRateLimit, BrowserSessionRateLimiter,
    BrowserSessionRateLimits, BrowserSessionState, RateLimitOutcome, RateLimitSubject,
    config::{is_same_site, parse_origin},
    connection_limits::ConnectionLimits,
    cookie::CookieSettings,
    crypto::{
        self, GRACE_ACCESS_TOKEN_FIELD, REFRESH_TOKEN_FIELD, SealedTokens, SessionCredential,
    },
    idp::{IdTokenVerifier, IdentityProvider, IdpError, TokenSet},
    ring_tests::{memory_keys, opened},
    router,
    service::Clock,
    store::{SessionAccess, SessionRow, SessionStore, SessionTransaction},
};

type TestError = Box<dyn Error + Send + Sync>;
pub(super) type TestResult = Result<(), TestError>;

const WEB_ORIGIN: &str = "http://localhost:5173";
const API_ORIGIN: &str = "http://localhost:8080";
const REDIRECT_URI: &str = "http://localhost:5173/auth/callback";
const SUBJECT: &str = "alice";
const ACCESS_LIFETIME: Duration = Duration::from_secs(300);

/// The default `database.max_connections` of `baukit-config`.
const CONNECTIONS: u32 = 10;

struct MemoryStore {
    rows: Arc<Mutex<BTreeMap<Uuid, SessionRow>>>,
    failing_commits: Arc<AtomicUsize>,
    connections: Arc<Semaphore>,
    ring: MemoryKeyRingStore,
    keys: ManagedKeys<MemoryKeyRingStore>,
}

fn connection_pool() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(CONNECTIONS as usize))
}

impl MemoryStore {
    async fn new() -> Result<Self, TestError> {
        let (ring, keys) = memory_keys().await?;
        Ok(Self {
            rows: Arc::default(),
            failing_commits: Arc::default(),
            connections: connection_pool(),
            ring,
            keys,
        })
    }

    async fn snapshot(&self) -> BTreeMap<Uuid, SessionRow> {
        self.rows.lock().await.clone()
    }

    async fn connection(&self) -> Result<OwnedSemaphorePermit, sqlx::Error> {
        Arc::clone(&self.connections)
            .acquire_owned()
            .await
            .map_err(|_| sqlx::Error::PoolClosed)
    }

    fn opened(
        &self,
        connection: OwnedSemaphorePermit,
        guard: OwnedMutexGuard<BTreeMap<Uuid, SessionRow>>,
    ) -> MemoryTransaction {
        let stored = self.ring.keys(self.keys.ring());
        MemoryTransaction {
            working: guard.clone(),
            guard,
            failing_commits: Arc::clone(&self.failing_commits),
            data_keys: stored.iter().map(|key| key.version).collect(),
            _connection: connection,
        }
    }
}

struct MemoryTransaction {
    guard: OwnedMutexGuard<BTreeMap<Uuid, SessionRow>>,
    working: BTreeMap<Uuid, SessionRow>,
    failing_commits: Arc<AtomicUsize>,
    data_keys: Vec<i32>,
    _connection: OwnedSemaphorePermit,
}

impl SessionStore for MemoryStore {
    type Keys = MemoryKeyRingStore;
    type Transaction = MemoryTransaction;

    fn keys(&self) -> &ManagedKeys<MemoryKeyRingStore> {
        &self.keys
    }

    fn connections(&self) -> u32 {
        CONNECTIONS
    }

    async fn begin(&self, _: &SessionAccess) -> Result<MemoryTransaction, sqlx::Error> {
        let connection = self.connection().await?;
        let guard = Arc::clone(&self.rows).lock_owned().await;
        Ok(self.opened(connection, guard))
    }

    async fn try_begin(&self, _: &SessionAccess) -> Result<Option<MemoryTransaction>, sqlx::Error> {
        let connection = self.connection().await?;
        let guard = Arc::clone(&self.rows).try_lock_owned().ok();
        Ok(guard.map(|guard| self.opened(connection, guard)))
    }
}

fn clear_tokens(row: &mut SessionRow) {
    row.tokens = None;
    row.grace_expires_at = None;
    row.grace_until = None;
}

impl SessionTransaction for MemoryTransaction {
    fn lock(
        &mut self,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<SessionRow>, sqlx::Error>> + Send {
        std::future::ready(Ok(self.working.get(&id).cloned()))
    }

    fn insert(
        &mut self,
        row: &SessionRow,
    ) -> impl Future<Output = Result<(), RowWriteError>> + Send {
        let version = row.tokens.as_ref().map(|tokens| tokens.key_version);
        if version.is_some_and(|version| !self.data_keys.contains(&version)) {
            return std::future::ready(Err(RowWriteError::KeyGone));
        }
        self.working.insert(row.id, row.clone());
        std::future::ready(Ok(()))
    }

    fn mark_rotated(
        &mut self,
        id: Uuid,
        successor: Uuid,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        if let Some(row) = self.working.get_mut(&id) {
            row.rotated_to = Some(successor);
            clear_tokens(row);
        }
        std::future::ready(Ok(()))
    }

    fn mark_presented(
        &mut self,
        id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        if let Some(row) = self.working.get_mut(&id) {
            row.last_used_at = now.max(row.created_at + SignedDuration::from_micros(1));
        }
        std::future::ready(Ok(()))
    }

    fn revoke_family(
        &mut self,
        family_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        for row in self.working.values_mut() {
            if row.family_id == family_id && row.revoked_at.is_none() {
                row.revoked_at = Some(now);
                clear_tokens(row);
            }
        }
        std::future::ready(Ok(()))
    }

    fn delete_family(
        &mut self,
        family_id: Uuid,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        self.working.retain(|_, row| row.family_id != family_id);
        std::future::ready(Ok(()))
    }

    fn family_head(
        &mut self,
        family_id: Uuid,
    ) -> impl Future<Output = Result<Option<SessionRow>, sqlx::Error>> + Send {
        let head = self
            .working
            .values()
            .filter(|row| row.family_id == family_id && row.rotated_to.is_none())
            .max_by_key(|row| row.created_at)
            .cloned();
        std::future::ready(Ok(head))
    }

    fn commit(mut self) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        if take_one(&self.failing_commits) {
            return std::future::ready(Err(sqlx::Error::PoolTimedOut));
        }
        *self.guard = std::mem::take(&mut self.working);
        std::future::ready(Ok(()))
    }
}

#[derive(Default)]
pub(super) struct FakeIdp {
    refreshes: AtomicUsize,
    revoked: StdMutex<Vec<String>>,
    refresh_delay: Option<Duration>,
    unavailable: bool,
    revocation_failure: Option<&'static str>,
    id_tokens: Option<IdTokenVerifier>,
    exchange_id_token: Option<String>,
    refresh_id_token: Option<String>,
    access_lifetime: Option<Duration>,
}

const UNREACHABLE_KEY_SET: &str = "unreachable key set";
const UNPUBLISHED_KEY: &str = "unpublished key";
/// Before a subject that the fake takes over without a signature.
const UNSIGNED_ID_TOKEN: &str = "id:";

impl FakeIdp {
    fn tokens(&self, serial: usize) -> TokenSet {
        let id_token = self
            .exchange_id_token
            .clone()
            .unwrap_or_else(|| format!("id:{SUBJECT}"));
        TokenSet {
            access_token: Zeroizing::new(format!("access-{serial}")),
            expires_in: self.access_lifetime.unwrap_or(ACCESS_LIFETIME),
            refresh_token: Some(Zeroizing::new(format!("refresh-{serial}"))),
            refresh_expires_in: None,
            id_token: Some(Zeroizing::new(id_token)),
        }
    }

    fn revoked(&self) -> Vec<String> {
        self.revoked
            .lock()
            .map(|revoked| revoked.clone())
            .unwrap_or_default()
    }

    fn refresh_count(&self) -> usize {
        self.refreshes.load(Ordering::SeqCst)
    }
}

impl IdentityProvider for FakeIdp {
    fn exchange(
        &self,
        code: &str,
        _code_verifier: &str,
        _redirect_uri: &str,
    ) -> impl Future<Output = Result<TokenSet, IdpError>> + Send {
        let result = if code == "good-code" {
            Ok(self.tokens(0))
        } else {
            Err(IdpError::InvalidGrant)
        };
        std::future::ready(result)
    }

    async fn refresh(&self, refresh_token: &str) -> Result<TokenSet, IdpError> {
        if let Some(delay) = self.refresh_delay {
            tokio::time::sleep(delay).await;
        }
        if self.unavailable {
            return Err(IdpError::Unavailable(EgressError::Timeout));
        }
        if self
            .revoked()
            .iter()
            .any(|revoked| revoked == refresh_token)
        {
            return Err(IdpError::InvalidGrant);
        }
        let serial = self.refreshes.fetch_add(1, Ordering::SeqCst) + 1;
        let mut tokens = self.tokens(serial);
        if let Some(id_token) = &self.refresh_id_token {
            tokens.id_token = Some(Zeroizing::new(id_token.clone()));
        }
        Ok(tokens)
    }

    fn revoke(&self, refresh_token: &str) -> impl Future<Output = Result<(), IdpError>> + Send {
        if let Ok(mut revoked) = self.revoked.lock() {
            revoked.push(refresh_token.to_owned());
        }
        std::future::ready(match self.revocation_failure {
            Some(cause) => Err(IdpError::Unavailable(EgressError::Transport(cause.into()))),
            None => Ok(()),
        })
    }

    async fn subject(&self, id_token: &str) -> Result<String, IdpError> {
        if let Some(verifier) = &self.id_tokens
            && !id_token.starts_with(UNSIGNED_ID_TOKEN)
        {
            return verifier.subject(id_token).await;
        }
        match id_token {
            UNREACHABLE_KEY_SET => Err(IdpError::KeysUnavailable(VerificationError::JwksTimeout)),
            UNPUBLISHED_KEY => Err(IdpError::InvalidIdToken(VerificationError::UnknownKeyId)),
            _ => id_token
                .strip_prefix(UNSIGNED_ID_TOKEN)
                .map(str::to_owned)
                .ok_or(IdpError::InvalidResponse("bad id token")),
        }
    }

    fn end_session_url(&self, id_token: Option<&str>) -> Option<String> {
        Some(format!(
            "https://idp.example/logout?hint={}",
            id_token.unwrap_or("none")
        ))
    }
}

pub(super) struct FakeClock {
    start: Timestamp,
    origin: std::time::Instant,
    now: StdMutex<Timestamp>,
}

impl FakeClock {
    fn new() -> Self {
        let start = jiff::tz::TimeZone::UTC
            .to_timestamp(jiff::civil::datetime(2026, 11, 7, 12, 0, 0, 0))
            .ok()
            .unwrap_or(Timestamp::MIN);
        Self {
            start,
            origin: baukit_core::clock::SystemClock.instant(),
            now: StdMutex::new(start),
        }
    }

    pub(super) fn advance(&self, delta: SignedDuration) {
        if let Ok(mut now) = self.now.lock() {
            *now += delta;
        }
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        self.now.lock().map(|now| *now).unwrap_or(Timestamp::MIN)
    }

    fn instant(&self) -> std::time::Instant {
        let elapsed = std::time::Duration::try_from(self.now().duration_since(self.start))
            .unwrap_or_default();
        self.origin + elapsed
    }
}

#[derive(Default)]
struct RecordingLimiter {
    calls: StdMutex<Vec<BrowserSessionRateLimit>>,
    limited_group: Option<&'static str>,
    unavailable: bool,
}

impl RecordingLimiter {
    fn limits(&self) -> Vec<BrowserSessionRateLimit> {
        self.calls
            .lock()
            .map(|calls| calls.clone())
            .unwrap_or_default()
    }

    fn calls(&self) -> Vec<&'static str> {
        self.limits().iter().map(|limit| limit.group).collect()
    }
}

impl BrowserSessionRateLimiter for RecordingLimiter {
    fn check(
        &self,
        limit: BrowserSessionRateLimit,
        _subject: RateLimitSubject<'_>,
    ) -> impl Future<Output = RateLimitOutcome> + Send {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(limit);
        }
        let outcome = if self.unavailable {
            RateLimitOutcome::Unavailable {
                retry_after: Duration::from_secs(1),
            }
        } else if self.limited_group == Some(limit.group) {
            RateLimitOutcome::Limited {
                retry_after: Duration::from_millis(6_200),
            }
        } else {
            RateLimitOutcome::Allowed
        };
        std::future::ready(outcome)
    }
}

fn local_config() -> Result<BrowserSessionConfig, TestError> {
    Ok(BrowserSessionConfig::new(
        "http://localhost:8180/realms/test",
        "web",
        "acme-session",
        API_ORIGIN,
    )?
    .with_redirect_uris([REDIRECT_URI]))
}

fn production_config() -> Result<BrowserSessionConfig, TestError> {
    Ok(BrowserSessionConfig::new(
        "https://identity.example.com/realms/test",
        "web",
        "acme-session",
        "https://api.example.com",
    )?
    .with_redirect_uris(["https://app.example.com/auth/callback"]))
}

fn take_one(counter: &AtomicUsize) -> bool {
    let mut current = counter.load(Ordering::SeqCst);
    while let Some(next) = current.checked_sub(1) {
        match counter.compare_exchange(current, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return true,
            Err(actual) => current = actual,
        }
    }
    false
}

fn local_http_options(origins: &[&str]) -> Result<HttpOptions, TestError> {
    let config = baukit_config::HttpConfig {
        cors_allowed_origins: origins.iter().map(|origin| (*origin).to_owned()).collect(),
        ..baukit_config::HttpConfig::default()
    };
    let mut options =
        HttpOptions::from_config_in(&config, baukit_core::DeploymentEnvironment::Local)?;
    options.allow_credentials = true;
    Ok(options)
}

fn http_options(origins: &[&str]) -> Result<HttpOptions, TestError> {
    let mut options = HttpOptions::default().with_allowed_origins(origins.iter().copied())?;
    options.allow_credentials = true;
    Ok(options)
}

pub(super) struct Harness {
    pub(super) app: Router,
    store: Arc<MemoryStore>,
    idp: Arc<FakeIdp>,
    pub(super) clock: Arc<FakeClock>,
    limiter: Arc<RecordingLimiter>,
}

async fn harness_with(
    config: BrowserSessionConfig,
    origins: &[&str],
    idp: FakeIdp,
    limiter: RecordingLimiter,
) -> Result<Harness, TestError> {
    let store = Arc::new(MemoryStore::new().await?);
    let idp = Arc::new(idp);
    let clock = Arc::new(FakeClock::new());
    let limiter = Arc::new(limiter);
    let state = BrowserSessionState::from_parts(
        config,
        &http_options(origins)?,
        Arc::clone(&store),
        Arc::clone(&idp),
        Arc::clone(&clock),
        Arc::clone(&limiter),
    )?;
    Ok(Harness {
        app: router(state),
        store,
        idp,
        clock,
        limiter,
    })
}

pub(super) async fn harness(idp: FakeIdp) -> Result<Harness, TestError> {
    harness_with(
        local_config()?.with_insecure_local_cookie(true),
        &[WEB_ORIGIN],
        idp,
        RecordingLimiter::default(),
    )
    .await
}

pub(super) fn request(
    path: &str,
    cookie: Option<&str>,
    body: Option<&Value>,
) -> Result<Request<Body>, TestError> {
    let mut builder = Request::post(format!("/auth/session/{path}"))
        .header(ORIGIN, WEB_ORIGIN)
        .header(BROWSER_SESSION_HEADER, "1");
    if let Some(cookie) = cookie {
        builder = builder.header(COOKIE, cookie);
    }
    let body = match body {
        Some(body) => {
            builder = builder.header(CONTENT_TYPE, "application/json");
            Body::from(body.to_string())
        }
        None => Body::empty(),
    };
    Ok(builder.body(body)?)
}

fn exchange_body() -> Value {
    serde_json::json!({
        "code": "good-code",
        "codeVerifier": "verifier",
        "redirectUri": REDIRECT_URI,
    })
}

fn set_cookie(response: &Response) -> Option<String> {
    response
        .headers()
        .get(SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

fn cookie_pair(set_cookie: &str) -> Result<String, TestError> {
    Ok(set_cookie
        .split(';')
        .next()
        .ok_or("empty Set-Cookie")?
        .to_owned())
}

async fn json(response: Response) -> Result<Value, TestError> {
    let bytes = to_bytes(response.into_body(), usize::MAX).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub(super) async fn send(app: &Router, request: Request<Body>) -> Result<Response, TestError> {
    Ok(app.clone().oneshot(request).await?)
}

pub(super) async fn signed_in(harness: &Harness) -> Result<String, TestError> {
    let response = send(
        &harness.app,
        request("exchange", None, Some(&exchange_body()))?,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    cookie_pair(&set_cookie(&response).ok_or("exchange set no cookie")?)
}

pub(super) struct Refreshed {
    status: StatusCode,
    pub(super) set_cookie: Option<String>,
    retry_after: Option<String>,
    body: Value,
}

pub(super) async fn refreshed(harness: &Harness, cookie: &str) -> Result<Refreshed, TestError> {
    let response = send(&harness.app, request("refresh", Some(cookie), None)?).await?;
    let status = response.status();
    let set_cookie = set_cookie(&response);
    let retry_after = response
        .headers()
        .get(axum::http::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    Ok(Refreshed {
        status,
        set_cookie,
        retry_after,
        body: json(response).await?,
    })
}

pub(super) async fn rotated_cookie(harness: &Harness, cookie: &str) -> Result<String, TestError> {
    let refreshed = refreshed(harness, cookie).await?;
    assert_eq!(refreshed.status, StatusCode::OK);
    cookie_pair(&refreshed.set_cookie.ok_or("no rotated cookie")?)
}

#[test]
fn production_cookie_has_host_prefix_and_secure_attributes() -> TestResult {
    let config = production_config()?;
    let cookie = CookieSettings::new(config.cookie_name(), true);
    let credential = SessionCredential::generate(&aws_lc_rs::rand::SystemRandom::new())?;
    let header = cookie
        .set(&credential, Duration::from_secs(2_592_000))
        .ok_or("cookie header")?;
    let header = header.to_str()?;
    assert!(header.starts_with("__Host-acme-session="));
    assert!(header.ends_with("; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=2592000"));
    assert!(!header.to_ascii_lowercase().contains("domain"));
    let cleared = cookie.clear().ok_or("clear header")?;
    assert_eq!(
        cleared.to_str()?,
        "__Host-acme-session=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0"
    );
    Ok(())
}

#[tokio::test]
async fn insecure_local_cookie_drops_prefix_and_secure() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let response = send(
        &harness.app,
        request("exchange", None, Some(&exchange_body()))?,
    )
    .await?;
    let cookie = set_cookie(&response).ok_or("no cookie")?;
    assert!(cookie.starts_with("acme-session="));
    assert!(cookie.ends_with("; Path=/; HttpOnly; SameSite=Strict; Max-Age=2592000"));
    Ok(())
}

#[test]
fn insecure_local_cookie_is_refused_with_a_non_local_origin() -> TestResult {
    let config = production_config()?.with_insecure_local_cookie(true);
    let result = config.validate(&http_options(&["https://app.example.com"])?);
    assert!(matches!(
        result,
        Err(BrowserSessionConfigError::InsecureCookieNotLocal)
    ));
    let mixed = local_config()?.with_insecure_local_cookie(true);
    let result = mixed.validate(&local_http_options(&[
        WEB_ORIGIN,
        "http://app.localtest.me",
    ])?);
    assert!(matches!(
        result,
        Err(BrowserSessionConfigError::InsecureCookieNotLocal)
    ));
    let local = local_config()?.with_insecure_local_cookie(true);
    assert!(local.validate(&http_options(&[WEB_ORIGIN])?).is_ok());
    Ok(())
}

#[tokio::test]
async fn router_refuses_empty_origins_and_disabled_credentials() -> TestResult {
    let config = local_config()?;
    let result = config.validate(&http_options(&[])?);
    assert!(matches!(
        result,
        Err(BrowserSessionConfigError::NoAllowedOrigins)
    ));
    let mut without_credentials = http_options(&[WEB_ORIGIN])?;
    without_credentials.allow_credentials = false;
    let result = config.validate(&without_credentials);
    assert!(matches!(
        result,
        Err(BrowserSessionConfigError::CredentialsDisabled)
    ));
    let without_redirects = local_config()?.with_redirect_uris(Vec::<String>::new());
    let result = without_redirects.validate(&http_options(&[WEB_ORIGIN])?);
    assert!(matches!(
        result,
        Err(BrowserSessionConfigError::NoRedirectUris)
    ));
    let result = harness_with(
        local_config()?,
        &[],
        FakeIdp::default(),
        RecordingLimiter::default(),
    )
    .await;
    assert!(result.is_err());
    Ok(())
}

fn same_site(left: &str, right: &str) -> Result<bool, TestError> {
    let left = parse_origin(left).ok_or("left origin")?;
    let right = parse_origin(right).ok_or("right origin")?;
    Ok(is_same_site(&left, &right))
}

#[test]
fn same_site_check_uses_the_public_suffix_list() -> TestResult {
    assert!(same_site(
        "https://app.example.com",
        "https://api.example.com"
    )?);
    assert!(same_site("https://example.com", "https://api.example.com")?);
    assert!(same_site(
        "https://app.example.co.uk",
        "https://api.example.co.uk"
    )?);
    assert!(same_site("http://localhost:5173", "http://localhost:8080")?);
    assert!(!same_site("https://a.github.io", "https://b.github.io")?);
    assert!(!same_site("https://example.co.uk", "https://other.co.uk")?);
    assert!(!same_site(
        "https://app.example.com",
        "https://api.example.org"
    )?);
    assert!(!same_site(
        "http://app.example.com",
        "https://api.example.com"
    )?);
    assert!(!same_site(
        "http://127.0.0.1:5173",
        "http://localhost:8080"
    )?);
    let config = production_config()?;
    assert!(
        config
            .validate(&http_options(&["https://app.example.com"])?)
            .is_ok()
    );
    let result = config.validate(&http_options(&[
        "https://app.example.com",
        "https://app.example.net",
    ])?);
    assert!(matches!(
        result,
        Err(BrowserSessionConfigError::CrossSiteOrigin(origin)) if origin == "https://app.example.net"
    ));
    Ok(())
}

#[test]
fn parse_origin_normalizes_and_rejects_non_http() {
    assert_eq!(
        parse_origin("https://App.Example.com:443/path").map(String::from),
        Some("https://app.example.com/".to_owned())
    );
    assert!(parse_origin("file:///etc/passwd").is_none());
    assert!(parse_origin("null").is_none());
}

fn csrf_cases() -> Vec<(&'static str, Option<&'static str>, Option<&'static str>)> {
    vec![
        ("missing header", Some(WEB_ORIGIN), None),
        ("wrong header value", Some(WEB_ORIGIN), Some("true")),
        ("missing origin", None, Some("1")),
        ("foreign origin", Some("https://evil.example"), Some("1")),
        (
            "same-site foreign port",
            Some("http://localhost:9999"),
            Some("1"),
        ),
        ("opaque origin", Some("null"), Some("1")),
    ]
}

#[tokio::test]
async fn csrf_matrix_rejects_every_incomplete_request() -> TestResult {
    let harness = harness_with(
        local_config()?.with_insecure_local_cookie(true),
        &[WEB_ORIGIN, "http://localhost:9000"],
        FakeIdp::default(),
        RecordingLimiter::default(),
    )
    .await?;
    for (name, origin, marker) in csrf_cases() {
        for path in ["exchange", "refresh", "logout"] {
            let mut builder = Request::post(format!("/auth/session/{path}"));
            if let Some(origin) = origin {
                builder = builder.header(ORIGIN, origin);
            }
            if let Some(marker) = marker {
                builder = builder.header(BROWSER_SESSION_HEADER, marker);
            }
            let response = send(&harness.app, builder.body(Body::empty())?).await?;
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{name} on {path}");
            assert_eq!(
                response
                    .headers()
                    .get(CACHE_CONTROL)
                    .map(|value| value.as_bytes()),
                Some(b"no-store".as_slice())
            );
            assert_eq!(json(response).await?["error"]["code"], "csrf_rejected");
        }
    }
    assert!(harness.limiter.calls().is_empty());
    let allowed = send(&harness.app, request("refresh", None, None)?).await?;
    assert_eq!(allowed.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn exchange_rejects_an_unknown_redirect_uri_and_a_bad_code() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let mut body = exchange_body();
    body["redirectUri"] = Value::from("https://evil.example/callback");
    let response = send(&harness.app, request("exchange", None, Some(&body))?).await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(json(response).await?["error"]["code"], "invalid_grant");
    let mut body = exchange_body();
    body["code"] = Value::from("used-code");
    let response = send(&harness.app, request("exchange", None, Some(&body))?).await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(harness.store.snapshot().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn exchange_returns_the_access_token_and_stores_only_ciphertext() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let response = send(
        &harness.app,
        request("exchange", None, Some(&exchange_body()))?,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(CACHE_CONTROL)
            .map(|value| value.as_bytes()),
        Some(b"no-store".as_slice())
    );
    let body = json(response).await?;
    assert_eq!(body["accessToken"], "access-0");
    assert_eq!(body["subject"], SUBJECT);
    let expected = harness.clock.now() + SignedDuration::from_secs(300);
    assert_eq!(body["expiresAt"], expected.as_millisecond());
    let rows = harness.store.snapshot().await;
    let row = rows.values().next().ok_or("no row")?;
    assert!(
        !row.tokens
            .as_ref()
            .ok_or("no tokens")?
            .refresh_token
            .windows(9)
            .any(|window| window == b"refresh-0")
    );
    assert_eq!(row.secret_hash.len(), 32);
    assert_eq!(row.family_id, row.id);
    Ok(())
}

#[tokio::test]
async fn refresh_rotates_the_cookie() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let refreshed_once = refreshed(&harness, &first).await?;
    assert_eq!(refreshed_once.status, StatusCode::OK);
    assert_eq!(refreshed_once.body["accessToken"], "access-1");
    let second = cookie_pair(&refreshed_once.set_cookie.ok_or("no rotated cookie")?)?;
    assert_ne!(second, first);
    let refreshed_twice = refreshed(&harness, &second).await?;
    assert_eq!(refreshed_twice.status, StatusCode::OK);
    assert_eq!(refreshed_twice.body["accessToken"], "access-2");
    Ok(())
}

#[tokio::test]
async fn old_secret_inside_the_grace_window_gets_the_successor_token() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let rotated = refreshed(&harness, &first).await?;
    harness.clock.advance(SignedDuration::from_secs(10));
    let replay = refreshed(&harness, &first).await?;
    assert_eq!(replay.status, StatusCode::OK);
    assert!(replay.set_cookie.is_none());
    assert_eq!(replay.body["accessToken"], rotated.body["accessToken"]);
    assert_eq!(replay.body["expiresAt"], rotated.body["expiresAt"]);
    assert_eq!(harness.idp.refresh_count(), 1);
    assert_eq!(harness.store.snapshot().await.len(), 2);
    Ok(())
}

#[tokio::test]
async fn old_secret_after_the_grace_window_revokes_the_family() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let second = rotated_cookie(&harness, &first).await?;
    rotated_cookie(&harness, &second).await?;
    harness
        .clock
        .advance(SignedDuration::from_secs(10) + SignedDuration::from_millis(1));
    let replay = refreshed(&harness, &first).await?;
    assert_eq!(replay.status, StatusCode::UNAUTHORIZED);
    assert_eq!(replay.body["error"]["code"], "session_expired");
    assert!(
        replay
            .set_cookie
            .ok_or("no cleared cookie")?
            .contains("Max-Age=0")
    );
    assert!(!harness.idp.revoked().is_empty());
    assert!(
        harness
            .store
            .snapshot()
            .await
            .values()
            .all(|row| row.revoked_at.is_some())
    );
    assert_eq!(
        refreshed(&harness, &second).await?.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(harness.idp.refresh_count(), 2);
    Ok(())
}

#[tokio::test]
async fn concurrent_refreshes_make_one_idp_call_and_one_successor() -> TestResult {
    let idp = FakeIdp {
        refresh_delay: Some(Duration::from_millis(50)),
        ..FakeIdp::default()
    };
    let harness = harness(idp).await?;
    let first = signed_in(&harness).await?;
    let (left, right) = tokio::join!(refreshed(&harness, &first), refreshed(&harness, &first));
    let (left, right) = (left?, right?);
    assert_eq!(left.status, StatusCode::OK);
    assert_eq!(right.status, StatusCode::OK);
    assert_eq!(left.body["accessToken"], right.body["accessToken"]);
    assert_eq!(
        usize::from(left.set_cookie.is_some()) + usize::from(right.set_cookie.is_some()),
        1
    );
    assert_eq!(harness.idp.refresh_count(), 1);
    assert_eq!(harness.store.snapshot().await.len(), 2);
    Ok(())
}

#[tokio::test]
async fn rotated_rows_hold_no_tokens() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let second = rotated_cookie(&harness, &first).await?;
    rotated_cookie(&harness, &second).await?;
    let rows = harness.store.snapshot().await;
    let rotated = rows
        .values()
        .filter(|row| row.rotated_to.is_some())
        .collect::<Vec<_>>();
    assert_eq!(rotated.len(), 2);
    assert!(rotated.iter().all(|row| row.tokens.is_none()));
    assert_eq!(
        refreshed(&harness, &first).await?.status,
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}

#[tokio::test]
async fn grace_token_sealed_for_one_row_fails_under_another_aad() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    rotated_cookie(&harness, &first).await?;
    let rows = harness.store.snapshot().await;
    let successor = rows
        .values()
        .find(|row| row.rotated_to.is_none())
        .ok_or("no successor")?;
    let original = rows
        .values()
        .find(|row| row.rotated_to.is_some())
        .ok_or("no original")?;
    let tokens = successor.tokens.as_ref().ok_or("no tokens")?;
    let sealed = tokens.grace_access_token.as_ref().ok_or("no grace token")?;
    let keys = &harness.store.keys;
    assert_eq!(
        opened(keys, successor, GRACE_ACCESS_TOKEN_FIELD).await?,
        "access-1"
    );
    let moved = SessionRow {
        id: original.id,
        ..successor.clone()
    };
    let other_subject = SessionRow {
        subject: "mallory".to_owned(),
        ..successor.clone()
    };
    let swapped_columns = SessionRow {
        tokens: Some(SealedTokens {
            refresh_token: sealed.clone(),
            ..tokens.clone()
        }),
        ..successor.clone()
    };
    for row in [moved, other_subject, swapped_columns] {
        for field in [GRACE_ACCESS_TOKEN_FIELD, REFRESH_TOKEN_FIELD] {
            assert!(opened(keys, &row, field).await.is_err());
        }
    }
    Ok(())
}

#[tokio::test]
async fn logout_revokes_deletes_and_returns_the_end_session_url() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let response = send(&harness.app, request("logout", Some(&first), None)?).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        set_cookie(&response)
            .ok_or("no cleared cookie")?
            .contains("Max-Age=0")
    );
    let body = json(response).await?;
    assert_eq!(
        body["endSessionUrl"],
        format!("https://idp.example/logout?hint=id:{SUBJECT}")
    );
    assert_eq!(harness.idp.revoked(), ["refresh-0"]);
    assert!(harness.store.snapshot().await.is_empty());
    assert_eq!(
        refreshed(&harness, &first).await?.status,
        StatusCode::UNAUTHORIZED
    );
    let response = send(&harness.app, request("logout", None, None)?).await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    Ok(())
}

#[tokio::test]
async fn refresh_without_a_valid_cookie_is_expired() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let refreshed = refreshed(&harness, "acme-session=garbage").await?;
    assert_eq!(refreshed.status, StatusCode::UNAUTHORIZED);
    assert_eq!(refreshed.body["error"]["code"], "session_expired");
    assert!(refreshed.set_cookie.is_some());
    Ok(())
}

#[tokio::test]
async fn database_outage_is_retryable_and_keeps_the_session() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    harness.store.connections.close();
    let refreshed = refreshed(&harness, &first).await?;
    assert_eq!(refreshed.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refreshed.body["error"]["code"], "unavailable");
    assert_eq!(refreshed.retry_after.as_deref(), Some("5"));
    assert!(refreshed.set_cookie.is_none());
    assert_eq!(harness.idp.refresh_count(), 0);
    Ok(())
}

#[tokio::test]
async fn idp_outage_is_retryable_and_keeps_the_session() -> TestResult {
    let harness = harness(FakeIdp {
        unavailable: true,
        ..FakeIdp::default()
    })
    .await?;
    let first = signed_in(&harness).await?;
    let refreshed = refreshed(&harness, &first).await?;
    assert_eq!(refreshed.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refreshed.body["error"]["code"], "idp_unavailable");
    assert_eq!(refreshed.retry_after.as_deref(), Some("5"));
    assert!(refreshed.set_cookie.is_none());
    let rows = harness.store.snapshot().await;
    assert!(
        rows.values()
            .all(|row| row.revoked_at.is_none() && row.rotated_to.is_none())
    );
    Ok(())
}

#[tokio::test]
async fn idle_timeout_ends_the_session_without_an_idp_call() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    harness.clock.advance(SignedDuration::from_hours(24 * 30));
    assert_eq!(
        refreshed(&harness, &first).await?.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(harness.idp.refresh_count(), 0);
    Ok(())
}

#[tokio::test]
async fn rate_limits_use_the_ip_and_session_buckets() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    refreshed(&harness, &first).await?;
    assert_eq!(
        harness.limiter.calls(),
        [
            AUTH_SESSION_IP_LIMIT.group,
            AUTH_SESSION_IP_LIMIT.group,
            AUTH_SESSION_ID_LIMIT.group
        ]
    );
    let limited = harness_with(
        local_config()?.with_insecure_local_cookie(true),
        &[WEB_ORIGIN],
        FakeIdp::default(),
        RecordingLimiter {
            limited_group: Some(AUTH_SESSION_IP_LIMIT.group),
            ..RecordingLimiter::default()
        },
    )
    .await?;
    let response = send(
        &limited.app,
        request("exchange", None, Some(&exchange_body()))?,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        response
            .headers()
            .get(RETRY_AFTER)
            .map(|value| value.as_bytes()),
        Some(b"7".as_slice())
    );
    assert_eq!(json(response).await?["error"]["code"], "rate_limited");
    Ok(())
}

#[tokio::test]
async fn unavailable_limiter_returns_503_with_a_short_retry_after() -> TestResult {
    let harness = harness_with(
        local_config()?.with_insecure_local_cookie(true),
        &[WEB_ORIGIN],
        FakeIdp::default(),
        RecordingLimiter {
            unavailable: true,
            ..RecordingLimiter::default()
        },
    )
    .await?;
    let response = send(
        &harness.app,
        request("exchange", None, Some(&exchange_body()))?,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response
            .headers()
            .get(RETRY_AFTER)
            .map(|value| value.as_bytes()),
        Some(b"1".as_slice())
    );
    assert_eq!(json(response).await?["error"]["code"], "unavailable");
    Ok(())
}

#[tokio::test]
async fn configured_rate_limits_reach_the_limiter_with_fixed_group_names() -> TestResult {
    let custom = BrowserSessionRateLimits {
        client_ip: BrowserSessionRateLimit {
            group: "ignored",
            requests_per_minute: 600,
            burst: 200,
        },
        session_id: BrowserSessionRateLimit {
            group: "ignored",
            requests_per_minute: 120,
            burst: 40,
        },
    };
    let harness = harness_with(
        local_config()?
            .with_insecure_local_cookie(true)
            .with_rate_limits(custom)?,
        &[WEB_ORIGIN],
        FakeIdp::default(),
        RecordingLimiter::default(),
    )
    .await?;
    let first = signed_in(&harness).await?;
    refreshed(&harness, &first).await?;
    let limits = harness.limiter.limits();
    assert_eq!(limits.len(), 3);
    assert_eq!(limits[0].group, AUTH_SESSION_IP_LIMIT.group);
    assert_eq!((limits[0].requests_per_minute, limits[0].burst), (600, 200));
    assert_eq!(limits[2].group, AUTH_SESSION_ID_LIMIT.group);
    assert_eq!((limits[2].requests_per_minute, limits[2].burst), (120, 40));
    Ok(())
}

const CLIENT_ID: &str = "web";
const ID_TOKEN_LIFETIME: Duration = Duration::from_secs(300);
const EXPIRED_SECONDS_AGO: u64 = 3_600;

fn id_token_verifier(server: &baukit_test::MockOidcServer) -> Result<IdTokenVerifier, TestError> {
    Ok(IdTokenVerifier::new(
        server.issuer(),
        CLIENT_ID,
        server.jwks_url(),
        Duration::from_secs(5),
    )?)
}

/// Serves one JWKS answer and counts the requests.
async fn serve_jwks(
    status: StatusCode,
    body: String,
) -> Result<(String, Arc<AtomicUsize>), TestError> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/jwks", listener.local_addr()?);
    let requests = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&requests);
    let app = Router::new().fallback(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        std::future::ready((status, body))
    });
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((url, requests))
}

#[tokio::test]
async fn refresh_keeps_every_session_while_the_key_set_is_broken() -> TestResult {
    const KEY_ID: &str = "without-a-modulus";
    const OVERSIZED: usize = 4 * 1024 * 1024;
    let server = baukit_test::MockOidcServer::start().await?;
    let claims = server.claims(SUBJECT, CLIENT_ID, ID_TOKEN_LIFETIME)?;
    let broken_key = serde_json::json!({"keys": [{"kty": "RSA", "kid": KEY_ID}]});
    for (status, body) in [
        (StatusCode::NOT_FOUND, String::new()),
        (StatusCode::OK, "{}".to_owned()),
        (StatusCode::OK, broken_key.to_string()),
        (StatusCode::OK, " ".repeat(OVERSIZED)),
    ] {
        let case = format!("{status} {}, {} bytes", body.trim(), body.len());
        let (jwks_url, requests) = serve_jwks(status, body).await?;
        let verifier = IdTokenVerifier::new(
            server.issuer(),
            CLIENT_ID,
            &jwks_url,
            Duration::from_secs(5),
        )?;
        let harness = harness(FakeIdp {
            id_tokens: Some(verifier),
            refresh_id_token: Some(server.mint_with_key_id(&claims, KEY_ID)?),
            ..FakeIdp::default()
        })
        .await?;
        let sessions = [signed_in(&harness).await?, signed_in(&harness).await?];
        for (caller, session) in ["first", "later"].into_iter().zip(sessions) {
            let answer = refreshed(&harness, &session).await?;
            assert_eq!(answer.status, StatusCode::OK, "{caller} caller, {case}");
            let cookie = cookie_pair(&answer.set_cookie.ok_or("no rotated cookie")?)?;
            let logout = send(&harness.app, request("logout", Some(&cookie), None)?).await?;
            assert_eq!(
                json(logout).await?["endSessionUrl"],
                format!("https://idp.example/logout?hint={UNSIGNED_ID_TOKEN}{SUBJECT}"),
                "{caller} caller, {case}"
            );
        }
        assert_eq!(requests.load(Ordering::SeqCst), 1, "{case}");
    }
    Ok(())
}

async fn exchange_with_id_token(
    server: &baukit_test::MockOidcServer,
    id_token: String,
) -> Result<(Response, Harness), TestError> {
    let harness = harness(FakeIdp {
        id_tokens: Some(id_token_verifier(server)?),
        exchange_id_token: Some(id_token),
        ..FakeIdp::default()
    })
    .await?;
    let response = send(
        &harness.app,
        request("exchange", None, Some(&exchange_body()))?,
    )
    .await?;
    Ok((response, harness))
}

#[tokio::test]
async fn exchange_accepts_a_verified_id_token() -> TestResult {
    let server = baukit_test::MockOidcServer::start().await?;
    let token = server.mint(&server.claims(SUBJECT, CLIENT_ID, ID_TOKEN_LIFETIME)?)?;
    let (response, harness) = exchange_with_id_token(&server, token).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await?["subject"], SUBJECT);
    assert_eq!(harness.store.snapshot().await.len(), 1);
    Ok(())
}

#[tokio::test]
async fn exchange_rejects_unverifiable_id_tokens_without_a_session() -> TestResult {
    let server = baukit_test::MockOidcServer::start().await?;
    let valid = server.claims(SUBJECT, CLIENT_ID, ID_TOKEN_LIFETIME)?;
    let forged = forge_signature(&server.mint(&valid)?)?;
    let wrong_audience =
        server.mint(&server.claims(SUBJECT, "other-client", ID_TOKEN_LIFETIME)?)?;
    let past = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        .saturating_sub(EXPIRED_SECONDS_AGO);
    let expired = server.mint(&valid.expires_at(past))?;
    for (case, token) in [
        ("forged", forged),
        ("wrong audience", wrong_audience),
        ("expired", expired),
    ] {
        let (response, harness) = exchange_with_id_token(&server, token).await?;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY, "{case}");
        assert!(set_cookie(&response).is_none(), "{case}");
        assert_eq!(
            json(response).await?["error"]["code"],
            "idp_invalid_response",
            "{case}"
        );
        assert!(harness.store.snapshot().await.is_empty(), "{case}");
    }
    Ok(())
}

#[tokio::test]
async fn refresh_keeps_the_session_while_the_signing_key_is_unknown() -> TestResult {
    let server = baukit_test::MockOidcServer::start().await?;
    let claims = server.claims(SUBJECT, CLIENT_ID, ID_TOKEN_LIFETIME)?;
    let signed_in_with = server.mint(&claims)?;
    for (refreshed_with, status) in [
        (server.mint(&claims)?, StatusCode::OK),
        (
            server.mint_with_key_id(&claims, "unpublished")?,
            StatusCode::OK,
        ),
        (
            forge_signature(&server.mint(&claims)?)?,
            StatusCode::BAD_GATEWAY,
        ),
        (
            server.mint(&server.claims("another-user", CLIENT_ID, ID_TOKEN_LIFETIME)?)?,
            StatusCode::BAD_GATEWAY,
        ),
    ] {
        let harness = harness(FakeIdp {
            id_tokens: Some(id_token_verifier(&server)?),
            exchange_id_token: Some(signed_in_with.clone()),
            refresh_id_token: Some(refreshed_with),
            ..FakeIdp::default()
        })
        .await?;
        let cookie = signed_in(&harness).await?;
        assert_eq!(refreshed(&harness, &cookie).await?.status, status);
    }
    Ok(())
}

fn forge_signature(token: &str) -> Result<String, TestError> {
    let (signed, signature) = token.rsplit_once('.').ok_or("token has no signature")?;
    let mut bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(signature)?;
    let first = bytes.first_mut().ok_or("empty signature")?;
    *first ^= 0xff;
    Ok(format!(
        "{signed}.{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    ))
}

#[path = "erasure_tests.rs"]
mod erasure;

#[path = "refresh_tests.rs"]
mod refresh;

#[path = "rotation_tests.rs"]
mod rotation;

#[tokio::test]
async fn exchange_records_one_login_per_issued_session() -> TestResult {
    let audit = baukit_audit::RecordingAuditEvents::new();
    let state = BrowserSessionState::from_parts(
        local_config()?.with_insecure_local_cookie(true),
        &http_options(&[WEB_ORIGIN])?,
        Arc::new(MemoryStore::new().await?),
        Arc::new(FakeIdp::default()),
        Arc::new(FakeClock::new()),
        Arc::new(RecordingLimiter::default()),
    )?
    .with_audit_events(audit.clone());
    let app: Router = router(state);
    let mut rejected = exchange_body();
    rejected["code"] = "bad-code".into();
    let response = send(&app, request("exchange", None, Some(&rejected))?).await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = send(&app, request("exchange", None, Some(&exchange_body()))?).await?;
    assert_eq!(response.status(), StatusCode::OK);

    assert_eq!(
        audit.actions(),
        [baukit_audit::RecordedAction {
            event_type: "login",
            accounts: vec![SUBJECT.to_owned()],
        }]
    );
    Ok(())
}

#[cfg(feature = "trace-validation")]
#[path = "trace_tests.rs"]
mod trace_tests;

#[path = "session_family_model_tests.rs"]
mod session_family_model;
