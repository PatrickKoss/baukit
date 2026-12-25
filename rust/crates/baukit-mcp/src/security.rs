use baukit_core::{
    clock::{Clock as _, SystemClock},
    error_text::error_without_values,
};
use baukit_telemetry::MetricLabel;
use std::{borrow::Borrow, sync::Arc};

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use baukit_auth::{IdentityVerifier, VerificationFailureLog};
use baukit_ratelimit::{Quota, RateLimitStore, RateLimitStoreError};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};
use serde_json::{Value, json};

use crate::{
    AuthenticationPolicy, McpConfig, McpConfigError, McpServices, PolicyDenial, Principal,
    PromptService, ResourceService, ToolService, VerifiedPrincipal,
    client_grant::grant_required,
    server::{Catalog, ProductServer, RegisteredServices, permitted_scopes, valid_scope},
};

const MAX_BEARER_TOKEN_BYTES: usize = 16 * 1024;
const IDENTITY_UNAVAILABLE_RETRY_AFTER_SECONDS: u64 = 5;
const INVALID_BEARER_BUCKET: &str = "invalid-bearer";
const API_TOKEN_BUCKET: &str = "token";
const OAUTH_BUCKET: &str = "oauth";
const USER_BUCKET: &str = "user";

struct Security<V, S, A> {
    config: McpConfig,
    verifier: Arc<V>,
    failures: Arc<VerificationFailureLog>,
    services: Arc<Catalog>,
    store: Arc<S>,
    quota: Quota,
    user_quota: Quota,
    metadata_url: String,
    initial_scopes: Arc<[String]>,
    policy: Arc<A>,
}

impl<V, S, A> Clone for Security<V, S, A> {
    fn clone(&self) -> Self {
        Self {
            config: self.config.clone(),
            verifier: Arc::clone(&self.verifier),
            failures: Arc::clone(&self.failures),
            services: Arc::clone(&self.services),
            store: Arc::clone(&self.store),
            quota: self.quota,
            user_quota: self.user_quota,
            metadata_url: self.metadata_url.clone(),
            initial_scopes: Arc::clone(&self.initial_scopes),
            policy: Arc::clone(&self.policy),
        }
    }
}

/// Mounts `/mcp` and both RFC 9728 discovery paths using the supplied verifier.
///
/// For OIDC tokens, the caller must enforce a resource audience or the documented
/// provider equivalent. API-token verifiers must check the current token store
/// for revocation and expiry on every request. `config.issuer` names the OAuth
/// authorization server in discovery.
/// The rate-limit store may be shared Redis.
///
/// # Errors
///
/// The errors of [`McpConfig::validate`], [`McpConfigError::Invalid`] for duplicate or invalid
/// service definitions, and [`McpConfigError::Quota`] for an invalid rate-limit quota.
pub async fn router<V, S, A, T, R, P>(
    config: McpConfig,
    verifier: V,
    services: McpServices<T, R, P>,
    store: S,
    policy: A,
) -> Result<Router, McpConfigError>
where
    V: IdentityVerifier,
    S: RateLimitStore,
    A: AuthenticationPolicy,
    T: ToolService,
    R: ResourceService,
    P: PromptService,
{
    if !config.enabled {
        return Ok(Router::new());
    }
    config.validate()?;
    register_request_families();
    let services = Arc::new(RegisteredServices::new(services)?);
    let initial_scopes = services.catalog.initial_scopes(&config);
    let metadata = config.metadata(initial_scopes.clone());
    let mut transport = StreamableHttpServerConfig::default();
    transport.legacy_session_mode = false;
    transport.json_response = true;
    transport.stateless_protocol_metadata_required = false;
    transport.max_request_body_bytes = config.max_request_body_bytes;
    transport.allowed_hosts.clone_from(&config.allowed_hosts);
    let server_services = Arc::clone(&services);
    let service = StreamableHttpService::new(
        move || Ok(ProductServer(Arc::clone(&server_services))),
        Arc::new(NeverSessionManager::default()),
        transport,
    );
    let security = Security {
        quota: config.quota()?,
        user_quota: config.user_quota()?,
        metadata_url: config.metadata_url()?,
        initial_scopes: initial_scopes.into(),
        config,
        verifier: Arc::new(verifier),
        failures: Arc::new(VerificationFailureLog::new()),
        services: Arc::clone(&services.catalog),
        store: Arc::new(store),
        policy: Arc::new(policy),
    };
    let mcp = Router::new()
        .route_service("/mcp", service)
        .layer(middleware::from_fn_with_state(
            security.clone(),
            authorize::<V, S, A>,
        ));
    let discovery = Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get({
                let metadata = metadata.clone();
                move || async move { Json(metadata) }
            }),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(move || async move { Json(metadata) }),
        )
        .layer(middleware::from_fn_with_state(
            security,
            check_authority::<V, S, A>,
        ));
    Ok(mcp.merge(discovery))
}

fn single_header(headers: &HeaderMap, name: header::HeaderName) -> Option<&HeaderValue> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

fn allowed(headers: &HeaderMap, config: &McpConfig) -> bool {
    let host_allowed = single_header(headers, header::HOST)
        .and_then(|host| host.to_str().ok())
        .is_some_and(|host| {
            host.parse::<http::uri::Authority>().is_ok()
                && config
                    .allowed_hosts
                    .iter()
                    .any(|allowed| host.eq_ignore_ascii_case(allowed))
        });
    if !host_allowed {
        return false;
    }
    if headers.get(header::ORIGIN).is_none() {
        return true;
    }
    single_header(headers, header::ORIGIN)
        .and_then(|origin| origin.to_str().ok())
        .is_some_and(|origin| {
            config
                .allowed_origins
                .iter()
                .any(|allowed| origin == allowed)
        })
}

async fn check_authority<V: IdentityVerifier, S: RateLimitStore, A: AuthenticationPolicy>(
    State(state): State<Security<V, S, A>>,
    request: Request,
    next: Next,
) -> Response {
    if !allowed(request.headers(), &state.config) {
        return error(StatusCode::FORBIDDEN, "invalid_host_or_origin");
    }
    next.run(request).await
}

const MCP_REQUESTS_TOTAL: &str = "mcp_requests_total";
const MCP_REQUEST_DURATION_SECONDS: &str = "mcp_request_duration_seconds";

/// Registers the request families so a scrape lists them before the first request.
///
/// The counter series carries no `status`, so it never invents a response code.
fn register_request_families() {
    metrics::counter!(MCP_REQUESTS_TOTAL).increment(0);
    let _registered = metrics::histogram!(MCP_REQUEST_DURATION_SECONDS);
}

async fn authorize<V: IdentityVerifier, S: RateLimitStore, A: AuthenticationPolicy>(
    State(state): State<Security<V, S, A>>,
    request: Request,
    next: Next,
) -> Response {
    let started = SystemClock.instant();
    let response = authorize_inner(&state, request, next).await;
    metrics::counter!(MCP_REQUESTS_TOTAL, "status" => MetricLabel::bounded(response.status().as_u16().to_string()).as_label())
        .increment(1);
    metrics::histogram!(MCP_REQUEST_DURATION_SECONDS).record(started.elapsed().as_secs_f64());
    response
}

async fn authorize_inner<V: IdentityVerifier, S: RateLimitStore, A: AuthenticationPolicy>(
    state: &Security<V, S, A>,
    request: Request,
    next: Next,
) -> Response {
    match admit(state, request).await {
        Ok(request) => {
            let mut response = next.run(request).await;
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Err(response) => *response,
    }
}

async fn admit<V: IdentityVerifier, S: RateLimitStore, A: AuthenticationPolicy>(
    state: &Security<V, S, A>,
    request: Request,
) -> Result<Request, Box<Response>> {
    if !allowed(request.headers(), &state.config) {
        return Err(Box::new(error(
            StatusCode::FORBIDDEN,
            "invalid_host_or_origin",
        )));
    }
    let presented = request.headers().contains_key(header::AUTHORIZATION);
    let Some(token) = bearer_token(request.headers()) else {
        return Err(reject_token(state, presented).await);
    };
    let verified = match verify(state, token).await {
        Ok(verified) => verified,
        Err(response) if response.status() == StatusCode::UNAUTHORIZED => {
            return Err(reject_token(state, true).await);
        }
        Err(response) => return Err(response),
    };
    consume_quota(state, &verified).await?;
    let principal = apply_policy(state, &verified, token).await?;
    consume_user_quota(state, &principal).await?;
    let mut request = if request.method() == Method::POST {
        screen_post_body(state, request, &principal).await?
    } else {
        request
    };
    request.extensions_mut().insert(principal);
    Ok(request)
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = single_header(headers, header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, token) = value.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("Bearer")
        && !token.is_empty()
        && token.len() <= MAX_BEARER_TOKEN_BYTES
        && !token.bytes().any(|byte| byte.is_ascii_whitespace()))
    .then_some(token)
}

fn invalid_token<V: IdentityVerifier, S: RateLimitStore, A: AuthenticationPolicy>(
    state: &Security<V, S, A>,
) -> Response {
    challenge(
        state,
        StatusCode::UNAUTHORIZED,
        "invalid_token",
        &state.initial_scopes,
    )
}

async fn verify<V: IdentityVerifier, S: RateLimitStore, A: AuthenticationPolicy>(
    state: &Security<V, S, A>,
    token: &str,
) -> Result<VerifiedPrincipal, Box<Response>> {
    match state.verifier.verify(token).await {
        Ok(principal) => Ok(principal),
        Err(cause) if cause.is_unavailable() => {
            state.failures.record(&cause);
            let mut response = error(StatusCode::SERVICE_UNAVAILABLE, "identity_unavailable");
            response.headers_mut().insert(
                header::RETRY_AFTER,
                HeaderValue::from(IDENTITY_UNAVAILABLE_RETRY_AFTER_SECONDS),
            );
            Err(Box::new(response))
        }
        Err(cause) if cause.is_misconfigured() => {
            state.failures.record(&cause);
            Err(Box::new(error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "identity_misconfigured",
            )))
        }
        Err(_) => Err(Box::new(invalid_token(state))),
    }
}

/// Hashes `len:part` pairs into `mcp:<kind>:<sha256 hex>`.
///
/// The length prefix keeps part boundaries unambiguous, and the hash keeps issuers,
/// subjects and client ids out of the rate-limit store.
fn quota_key(kind: &str, parts: &[&str]) -> String {
    let mut context = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
    for part in parts {
        context.update(part.len().to_string().as_bytes());
        context.update(b":");
        context.update(part.as_bytes());
    }
    let hex: String = context
        .finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("mcp:{kind}:{hex}")
}

/// Counts a malformed or rejected bearer against one shared per-resource bucket.
///
/// Returns 429 once that bucket is spent and 401 otherwise, including when the
/// store is unavailable, so the denial never weakens.
async fn reject_token<V: IdentityVerifier, S: RateLimitStore, A: AuthenticationPolicy>(
    state: &Security<V, S, A>,
    presented: bool,
) -> Box<Response> {
    if !presented {
        return Box::new(invalid_token(state));
    }
    let key = quota_key(INVALID_BEARER_BUCKET, &[&state.config.resource_url]);
    match state.store.check_and_consume(&key, state.quota).await {
        Ok(decision) if !decision.allowed => {
            metrics::counter!("http_rate_limit_decisions_total", "scope" => "mcp", "outcome" => "limited").increment(1);
            Box::new(rate_limited(decision.retry_after))
        }
        Ok(_) => Box::new(invalid_token(state)),
        Err(store_error) => {
            log_store_failure(&store_error);
            Box::new(invalid_token(state))
        }
    }
}

fn log_store_failure(error: &RateLimitStoreError) {
    tracing::error!(
        error = %error_without_values(error),
        "the rate limit store of MCP failed"
    );
}

fn rate_limited(retry_after: std::time::Duration) -> Response {
    let mut response = error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    response.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from(retry_after.as_secs().max(1)),
    );
    response
}

async fn consume_quota<V: IdentityVerifier, S: RateLimitStore, A: AuthenticationPolicy>(
    state: &Security<V, S, A>,
    principal: &VerifiedPrincipal,
) -> Result<(), Box<Response>> {
    consume(state, &identity_key(&state.config, principal), state.quota).await
}

/// Gives every API token and every OAuth client of a subject its own bucket.
fn identity_key(config: &McpConfig, principal: &VerifiedPrincipal) -> String {
    match principal.api_token() {
        Some(api_token) => quota_key(
            API_TOKEN_BUCKET,
            &[&config.resource_url, &api_token.id.to_string()],
        ),
        None => quota_key(
            OAUTH_BUCKET,
            &[
                &config.resource_url,
                principal.issuer().unwrap_or_default(),
                principal.subject(),
                principal.client_id().unwrap_or_default(),
            ],
        ),
    }
}

/// Bounds one resolved product user across every identity the policy maps onto it.
async fn consume_user_quota<V: IdentityVerifier, S: RateLimitStore, A: AuthenticationPolicy>(
    state: &Security<V, S, A>,
    principal: &Principal,
) -> Result<(), Box<Response>> {
    let key = quota_key(
        USER_BUCKET,
        &[&state.config.resource_url, principal.subject()],
    );
    consume(state, &key, state.user_quota).await
}

async fn consume<V: IdentityVerifier, S: RateLimitStore, A: AuthenticationPolicy>(
    state: &Security<V, S, A>,
    key: &str,
    quota: Quota,
) -> Result<(), Box<Response>> {
    let decision = match state.store.check_and_consume(key, quota).await {
        Ok(decision) => decision,
        Err(store_error) => {
            log_store_failure(&store_error);
            return Err(Box::new(error(
                StatusCode::SERVICE_UNAVAILABLE,
                "rate_limit_unavailable",
            )));
        }
    };
    let outcome = MetricLabel::fixed(if decision.allowed {
        "allowed"
    } else {
        "limited"
    });
    metrics::counter!("http_rate_limit_decisions_total", "scope" => "mcp", "outcome" => outcome.as_label())
        .increment(1);
    if decision.allowed {
        return Ok(());
    }
    Err(Box::new(rate_limited(decision.retry_after)))
}

async fn apply_policy<V: IdentityVerifier, S: RateLimitStore, A: AuthenticationPolicy>(
    state: &Security<V, S, A>,
    verified: &VerifiedPrincipal,
    token: &str,
) -> Result<Principal, Box<Response>> {
    let started = SystemClock.instant();
    let result = state.policy.authenticate(verified, token).await;
    let outcome = match &result {
        Ok(_) => "allowed",
        Err(PolicyDenial::Inactive) => "inactive",
        Err(PolicyDenial::InsufficientScope(_)) => "insufficient_scope",
        Err(PolicyDenial::GrantRequired(_)) => "grant_required",
        Err(PolicyDenial::Unavailable) => "unavailable",
        Err(PolicyDenial::RateLimited(_)) => "limited",
    };
    metrics::counter!(
        "mcp_authentication_policy_decisions_total",
        "outcome" => MetricLabel::fixed(outcome).as_label()
    )
    .increment(1);
    metrics::histogram!("mcp_authentication_policy_duration_seconds")
        .record(started.elapsed().as_secs_f64());
    result.map_err(|denial| Box::new(policy_denial(state, denial)))
}

/// Buffers a POST body to reject batches, answer cancellation notifications, and check tool scopes.
async fn screen_post_body<V: IdentityVerifier, S: RateLimitStore, A: AuthenticationPolicy>(
    state: &Security<V, S, A>,
    request: Request,
    principal: &Principal,
) -> Result<Request, Box<Response>> {
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, state.config.max_request_body_bytes).await else {
        return Err(Box::new(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request_too_large",
        )));
    };
    let Ok(message) = serde_json::from_slice::<Value>(&bytes) else {
        return Err(Box::new(error(StatusCode::BAD_REQUEST, "invalid_json")));
    };
    if message.is_array() {
        return Err(Box::new(error(
            StatusCode::BAD_REQUEST,
            "batch_not_supported",
        )));
    }
    if has_fractional_id(message.get("id")) {
        return Err(Box::new(invalid_id()));
    }
    if is_cancel_notification(&message) {
        if has_fractional_id(message.pointer("/params/requestId")) {
            return Err(Box::new(invalid_id()));
        }
        if let Some(id) = message
            .pointer("/params/requestId")
            .and_then(|id| serde_json::from_value(id.clone()).ok())
        {
            state.services.requests.cancel(principal, &id);
        }
        return Err(Box::new(
            (StatusCode::ACCEPTED, [(header::CACHE_CONTROL, "no-store")]).into_response(),
        ));
    }
    if let Some(scopes) = state.services.required_scopes(&message)
        && !permitted_scopes(principal, &scopes)
        && grant_required(principal, &scopes).is_none()
    {
        return Err(Box::new(challenge(
            state,
            StatusCode::FORBIDDEN,
            "insufficient_scope",
            &scopes,
        )));
    }
    Ok(Request::from_parts(parts, Body::from(bytes)))
}

fn has_fractional_id(id: Option<&Value>) -> bool {
    id.is_some_and(|id| id.is_number() && !id.is_i64() && !id.is_u64())
}

fn invalid_id() -> Response {
    (
        StatusCode::BAD_REQUEST,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "jsonrpc": "2.0",
            "id": null,
            "error": {"code": -32600, "message": "Invalid Request: id must be a string or an integer"},
        })),
    )
        .into_response()
}

fn is_cancel_notification(message: &Value) -> bool {
    message.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
        && message.get("id").is_none()
        && message.get("method").and_then(Value::as_str) == Some("notifications/cancelled")
}

fn policy_denial<V: IdentityVerifier, S: RateLimitStore, A: AuthenticationPolicy>(
    state: &Security<V, S, A>,
    denial: PolicyDenial,
) -> Response {
    match denial {
        PolicyDenial::Inactive => invalid_token(state),
        PolicyDenial::InsufficientScope(scopes) => {
            if scopes.is_empty() || scopes.iter().any(|scope| !valid_scope(scope)) {
                return error(StatusCode::INTERNAL_SERVER_ERROR, "invalid_policy_scopes");
            }
            challenge(state, StatusCode::FORBIDDEN, "insufficient_scope", &scopes)
        }
        PolicyDenial::GrantRequired(denial) => (
            StatusCode::FORBIDDEN,
            [(header::CACHE_CONTROL, "no-store")],
            Json(crate::client_grant::denial_content(&denial, "error")),
        )
            .into_response(),
        PolicyDenial::Unavailable => {
            let mut response = error(
                StatusCode::SERVICE_UNAVAILABLE,
                "authentication_policy_unavailable",
            );
            response.headers_mut().insert(
                header::RETRY_AFTER,
                HeaderValue::from(IDENTITY_UNAVAILABLE_RETRY_AFTER_SECONDS),
            );
            response
        }
        PolicyDenial::RateLimited(retry_after) => {
            let mut response = error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
            if let Ok(value) = HeaderValue::from_str(&retry_after.as_secs().max(1).to_string()) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
            response
        }
    }
}

fn challenge<V: IdentityVerifier, S: RateLimitStore, A: AuthenticationPolicy>(
    state: &Security<V, S, A>,
    status: StatusCode,
    code: &str,
    scopes: &[impl Borrow<str>],
) -> Response {
    let scope = if scopes.is_empty() {
        String::new()
    } else {
        format!(", scope=\"{}\"", scopes.join(" "))
    };
    let value = format!(
        "Bearer resource_metadata=\"{}\", error=\"{code}\"{scope}",
        state.metadata_url
    );
    let mut response = error(status, code);
    match HeaderValue::from_str(&value) {
        Ok(value) => {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, value);
            response
        }
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "invalid_challenge_configuration",
        ),
    }
}

fn error(status: StatusCode, code: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"error": code})),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_keys_cannot_collide_across_part_boundaries() {
        let split_a = quota_key(OAUTH_BUCKET, &["https://mcp/x", "https://idp:a", "b"]);
        let split_b = quota_key(OAUTH_BUCKET, &["https://mcp/x", "https://idp", "a:b"]);
        assert_ne!(split_a, split_b);
        assert_ne!(
            quota_key(OAUTH_BUCKET, &["ab", "c"]),
            quota_key(OAUTH_BUCKET, &["a", "bc"])
        );
        assert_ne!(
            quota_key(USER_BUCKET, &["https://mcp/x", "alice"]),
            quota_key(OAUTH_BUCKET, &["https://mcp/x", "alice"])
        );
    }

    #[test]
    fn quota_keys_hash_identity_parts() {
        let key = quota_key(
            OAUTH_BUCKET,
            &["https://mcp/x", "https://idp.example", "alice", "cli"],
        );
        let digest = key.strip_prefix("mcp:oauth:").unwrap_or_default();
        assert_eq!(digest.len(), 64);
        assert!(
            digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        );
        for part in ["idp.example", "alice", "cli", "mcp/x"] {
            assert!(!key.contains(part), "{key} leaks {part}");
        }
    }

    #[test]
    fn host_and_origin_are_exact_and_duplicates_fail_closed() {
        let config = McpConfig {
            allowed_hosts: vec!["mcp.example:443".into()],
            allowed_origins: vec!["https://client.example".into()],
            ..Default::default()
        };
        let mut headers = HeaderMap::new();
        assert!(!allowed(&headers, &config));
        headers.insert(header::HOST, HeaderValue::from_static("MCP.EXAMPLE:443"));
        assert!(allowed(&headers, &config));
        for host in [
            "mcp.example",
            "evil.example:443",
            "mcp.example:443.evil",
            "user@mcp.example:443",
        ] {
            headers.insert(header::HOST, HeaderValue::from_str(host).expect("header"));
            assert!(!allowed(&headers, &config), "{host}");
        }
        headers.insert(header::HOST, HeaderValue::from_static("mcp.example:443"));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://client.example"),
        );
        assert!(allowed(&headers, &config));
        headers.append(
            header::ORIGIN,
            HeaderValue::from_static("https://client.example"),
        );
        assert!(!allowed(&headers, &config));
        headers.remove(header::ORIGIN);
        for origin in [
            "null",
            "https://client.example.evil",
            "http://client.example",
            "https://client.example/",
        ] {
            headers.insert(
                header::ORIGIN,
                HeaderValue::from_str(origin).expect("header"),
            );
            assert!(!allowed(&headers, &config), "{origin}");
        }
        headers.remove(header::ORIGIN);
        headers.append(header::HOST, HeaderValue::from_static("mcp.example:443"));
        assert!(!allowed(&headers, &config));
    }
}
