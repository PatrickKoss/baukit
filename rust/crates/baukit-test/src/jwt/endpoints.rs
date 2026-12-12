use std::{
    sync::atomic::Ordering,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use aws_lc_rs::{digest, signature};
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header::WWW_AUTHENTICATE},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use baukit_auth::constant_time_eq;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::time::sleep;

use super::{
    AUTHORIZATION_CODE_LIFETIME, GRANT_ACCESS_TOKEN_LIFETIME, JWKS_PATH, MAX_PKCE_VERIFIER_LENGTH,
    MIN_PKCE_VERIFIER_LENGTH, MockSession, MockState,
    clients::{Caller, ClientFields, MockWrongSecretAnswer, Refusal, authenticate},
    issue_session, mint_session_access_token, origin,
};

#[derive(Deserialize)]
pub(super) struct TokenEndpointRequest {
    pub(super) grant_type: String,
    pub(super) refresh_token: Option<String>,
    pub(super) code: Option<String>,
    pub(super) redirect_uri: Option<String>,
    pub(super) code_verifier: Option<String>,
}

#[derive(Deserialize)]
struct IntrospectionRequest {
    token: String,
}

#[derive(Deserialize, Serialize)]
pub(super) struct TokenEndpointResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) access_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) refresh_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) expires_in: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) error: Option<String>,
}

pub(super) async fn discovery(State(state): State<MockState>) -> Json<Value> {
    let mut methods = vec!["client_secret_basic", "client_secret_post", "none"];
    if state.registry.trusts_assertions() {
        methods.push("private_key_jwt");
    }
    Json(json!({
        "issuer": state.issuer,
        "jwks_uri": format!("{}{JWKS_PATH}", origin(&state.issuer)),
        "authorization_endpoint": format!("{}/protocol/openid-connect/auth", state.issuer),
        "token_endpoint": format!("{}/protocol/openid-connect/token", state.issuer),
        "introspection_endpoint": format!("{}/protocol/openid-connect/token/introspect", state.issuer),
        "grant_types_supported": ["authorization_code", "refresh_token", "client_credentials"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": methods,
        "id_token_signing_alg_values_supported": ["RS256"]
    }))
}

pub(super) async fn token_endpoint(
    State(state): State<MockState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some((request, fields)) = parse::<TokenEndpointRequest>(&body) else {
        return token_error(StatusCode::BAD_REQUEST, "invalid_request");
    };
    if request.grant_type == "refresh_token" {
        count_refresh(&state).await;
    }
    let caller = match authenticate(&state, &headers, &fields).await {
        Ok(caller) => caller,
        Err(refusal) => return refused(&state, &refusal),
    };
    match request.grant_type.as_str() {
        "refresh_token" => refresh_token(&state, &caller, &request),
        "authorization_code" => authorization_code(&state, &caller, &request),
        "client_credentials" => client_credentials(&state, caller),
        _ => token_error(StatusCode::BAD_REQUEST, "unsupported_grant_type"),
    }
}

pub(super) async fn introspection_endpoint(
    State(state): State<MockState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some((request, fields)) = parse::<IntrospectionRequest>(&body) else {
        return token_error(StatusCode::BAD_REQUEST, "invalid_request");
    };
    let Ok(Caller::Client { .. }) = authenticate(&state, &headers, &fields).await else {
        return invalid_client();
    };
    Json(introspect(&state, &request.token).unwrap_or_else(|| json!({"active": false})))
        .into_response()
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Option<(T, ClientFields)> {
    Some((
        serde_html_form::from_bytes(body).ok()?,
        serde_html_form::from_bytes(body).ok()?,
    ))
}

fn introspect(state: &MockState, token: &str) -> Option<Value> {
    let session = state
        .sessions
        .read()
        .expect("mock session lock")
        .get(token)
        .cloned();
    if let Some(session) = session {
        return (!session.refresh_rejected && !session.revoked).then(|| {
            json!({
                "active": true,
                "sub": session.subject,
                "client_id": session.client_id,
                "iss": state.issuer,
            })
        });
    }
    let (signed, signature) = token.rsplit_once('.')?;
    let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
    if !published_key_verifies(state, signed.as_bytes(), &signature) {
        return None;
    }
    let (_, payload) = signed.split_once('.')?;
    let mut claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    if claims.get("iss")?.as_str()? != state.issuer || claims.get("exp")?.as_u64()? <= now {
        return None;
    }
    let fields = claims.as_object_mut()?;
    fields.insert("active".to_owned(), Value::Bool(true));
    fields.insert("token_type".to_owned(), Value::from("Bearer"));
    Some(claims)
}

fn published_key_verifies(state: &MockState, message: &[u8], signature: &[u8]) -> bool {
    let keys = state.keys.read().expect("mock JWKS lock");
    keys.iter().any(|key| {
        let part = |name: &str| URL_SAFE_NO_PAD.decode(key.get(name)?.as_str()?).ok();
        let (Some(n), Some(e)) = (part("n"), part("e")) else {
            return false;
        };
        signature::RsaPublicKeyComponents { n, e }
            .verify(&signature::RSA_PKCS1_2048_8192_SHA256, message, signature)
            .is_ok()
    })
}

async fn count_refresh(state: &MockState) {
    state.refresh_requests.fetch_add(1, Ordering::SeqCst);
    let delay = state.refresh_delay_millis.load(Ordering::SeqCst);
    if delay > 0 {
        sleep(Duration::from_millis(delay)).await;
    }
}

fn refresh_token(state: &MockState, caller: &Caller, request: &TokenEndpointRequest) -> Response {
    let Some(refresh_token) = &request.refresh_token else {
        return token_error(StatusCode::BAD_REQUEST, "invalid_request");
    };
    let session = state
        .sessions
        .read()
        .expect("mock session lock")
        .get(refresh_token)
        .cloned();
    let Some(session) = session else {
        return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
    };
    if session.refresh_rejected || session.revoked {
        return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
    }
    if let Some(owner) = session.client_id.as_deref() {
        match caller.client_id() {
            Some(client_id) if client_id != owner => {
                return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
            }
            None if state.registry.must_authenticate(owner) => return invalid_client(),
            _ => {}
        }
    }
    match mint_session_access_token(state, &session) {
        Ok(access_token) => token_success(
            access_token,
            Some(refresh_token.clone()),
            session.access_token_lifetime,
        ),
        Err(_) => token_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error"),
    }
}

fn token_error(status: StatusCode, code: &str) -> Response {
    (
        status,
        Json(TokenEndpointResponse {
            access_token: None,
            refresh_token: None,
            expires_in: None,
            token_type: None,
            error: Some(code.to_owned()),
        }),
    )
        .into_response()
}

pub(super) fn authorization_code(
    state: &MockState,
    caller: &Caller,
    request: &TokenEndpointRequest,
) -> Response {
    let (Some(code), Some(client_id), Some(redirect_uri), Some(verifier)) = (
        &request.code,
        caller.client_id(),
        &request.redirect_uri,
        &request.code_verifier,
    ) else {
        return token_error(StatusCode::BAD_REQUEST, "invalid_request");
    };
    let code = state.codes.write().expect("mock code lock").remove(code);
    let Some(code) = code else {
        return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
    };
    if code.client_id != client_id
        || code.redirect_uri != *redirect_uri
        || code.issued_at.elapsed() >= AUTHORIZATION_CODE_LIFETIME
        || !pkce_matches(verifier, &code.code_challenge)
    {
        return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
    }
    let session = MockSession {
        subject: code.subject,
        audience: code.client_id.clone(),
        client_id: Some(code.client_id),
        access_token_lifetime: GRANT_ACCESS_TOKEN_LIFETIME,
        refresh_rejected: false,
        revoked: false,
    };
    match issue_session(state, session) {
        Ok(session) => token_success(
            session.access_token,
            Some(session.refresh_token),
            session.expires_in,
        ),
        Err(_) => token_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error"),
    }
}

pub(super) fn pkce_matches(verifier: &str, challenge: &str) -> bool {
    if !(MIN_PKCE_VERIFIER_LENGTH..=MAX_PKCE_VERIFIER_LENGTH).contains(&verifier.len())
        || !verifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte))
    {
        return false;
    }
    let expected = URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
    constant_time_eq(expected.as_bytes(), challenge.as_bytes())
}

fn client_credentials(state: &MockState, caller: Caller) -> Response {
    let (client_id, audience) = match caller {
        Caller::Client {
            client_id,
            audience,
        } => (client_id, audience),
        Caller::Public { .. } => {
            return token_error(StatusCode::BAD_REQUEST, "unauthorized_client");
        }
        Caller::Unchecked { .. } => return invalid_client(),
    };
    let session = MockSession {
        subject: client_id.clone(),
        audience,
        client_id: Some(client_id),
        access_token_lifetime: GRANT_ACCESS_TOKEN_LIFETIME,
        refresh_rejected: false,
        revoked: false,
    };
    match mint_session_access_token(state, &session) {
        Ok(token) => token_success(token, None, session.access_token_lifetime),
        Err(_) => token_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error"),
    }
}

fn refused(state: &MockState, refusal: &Refusal) -> Response {
    match (refusal, state.registry.wrong_secret_answer()) {
        (Refusal::Secret, MockWrongSecretAnswer::UnauthorizedClient) => {
            token_error(StatusCode::UNAUTHORIZED, "unauthorized_client")
        }
        _ => invalid_client(),
    }
}

fn invalid_client() -> Response {
    let mut response = token_error(StatusCode::UNAUTHORIZED, "invalid_client");
    response.headers_mut().insert(
        WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"baukit-test\""),
    );
    response
}

fn token_success(
    access_token: String,
    refresh_token: Option<String>,
    lifetime: Duration,
) -> Response {
    (
        StatusCode::OK,
        Json(TokenEndpointResponse {
            access_token: Some(access_token),
            refresh_token,
            expires_in: Some(lifetime.as_secs()),
            token_type: Some("Bearer".to_owned()),
            error: None,
        }),
    )
        .into_response()
}
