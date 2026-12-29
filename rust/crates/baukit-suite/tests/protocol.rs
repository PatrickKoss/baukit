use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use baukit_core::webhook_signature::{sign_webhook_hmac_sha256, verify_webhook_hmac_sha256};
use baukit_credential_vault::{CredentialSecrets, EncryptedField, SealedCredentials};
use baukit_events::EventEnvelope;
use baukit_jobs::{
    JobStore, NewJob, PostgresJobStore, TerminalJobCleanupOutcome, TerminalJobCutoffs,
};
use baukit_test::{ScriptedWebhookReceiver, ScriptedWebhookResponse};
use jiff::SignedDuration;
use jiff::Timestamp;
use jiff_sqlx::ToSqlx;

use baukit_core::rng::SecretRng as _;
use baukit_ratelimit::InMemoryRateLimitStore;
use baukit_suite::adapters::peer::ReqwestSuitePeerClient;
use baukit_suite::adapters::postgres::*;
use baukit_suite::domain::*;
use baukit_suite::ports::*;
use baukit_suite::services::*;
use baukit_test::SeededSecretRng;

use crate::{
    ring,
    system_scope::{InSystemScope as _, system_scope},
};

struct TestPorts;
impl SuitePorts for TestPorts {
    type Store = PostgresSuiteLinkStore;
    type Outbox = PostgresSuiteEventOutbox<Identities>;
    type Peer = TestPeer;
    type Limiter = TestLimiter;
    type Replay = History;
    type Identities = Identities;
    type Clock = baukit_core::clock::SystemClock;
    type SecretRng = SeededSecretRng;
}

static NEXT_SECRET_SEED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
type SuiteContext = baukit_suite::services::SuiteContext<TestPorts>;
type SuiteLinkService = baukit_suite::services::SuiteLinkService<TestPorts>;
type SuiteDeliveryService = baukit_suite::services::SuiteDeliveryService<TestPorts>;
type SuiteIngestService<A = NoSuiteApplier> =
    baukit_suite::services::SuiteIngestService<TestPorts, A>;
type SuiteModule<A = NoSuiteApplier> = baukit_suite::services::SuiteModule<TestPorts, A>;

/// The default HTTP peer, or a test double a test swaps in.
enum TestPeer {
    Http(Box<ReqwestSuitePeerClient>),
    InProcess(Arc<baukit_test::suite::InProcessSuitePeer>),
    Scripted(Arc<ScriptedExchangePeer>),
    #[cfg(feature = "trace-validation")]
    Gated(Arc<link_trace::GatedPeer>),
}
impl SuitePeerClient for TestPeer {
    async fn exchange(
        &self,
        peer: &ActivePeer,
        request: &ExchangeRequest,
    ) -> Result<ExchangeResponse, SuitePeerError> {
        match self {
            Self::Http(client) => client.exchange(peer, request).await,
            Self::InProcess(client) => client.exchange(peer, request).await,
            Self::Scripted(client) => client.exchange(peer, request).await,
            #[cfg(feature = "trace-validation")]
            Self::Gated(client) => client.exchange(request).await,
        }
    }
    async fn revoke(
        &self,
        peer: &ActivePeer,
        call: SuiteSignedCall<'_>,
    ) -> Result<SuitePeerResponse, SuitePeerError> {
        match self {
            Self::Http(client) => client.revoke(peer, call).await,
            Self::InProcess(client) => client.revoke(peer, call).await,
            Self::Scripted(client) => client.revoke(peer, call).await,
            #[cfg(feature = "trace-validation")]
            Self::Gated(_) => Err(SuitePeerError::Transport),
        }
    }
    async fn deliver(
        &self,
        peer: &ActivePeer,
        call: SuiteSignedCall<'_>,
    ) -> Result<SuitePeerResponse, SuitePeerError> {
        match self {
            Self::Http(client) => client.deliver(peer, call).await,
            Self::InProcess(client) => client.deliver(peer, call).await,
            Self::Scripted(client) => client.deliver(peer, call).await,
            #[cfg(feature = "trace-validation")]
            Self::Gated(_) => Err(SuitePeerError::Transport),
        }
    }
}

/// The default in-memory store, or a fixed window a test swaps in and inspects.
#[derive(Clone)]
enum TestLimiter {
    Memory(Arc<InMemoryRateLimitStore>),
    Fixed(Arc<FixedWindowLimiter>),
}

impl baukit_ratelimit::RateLimitStore for TestLimiter {
    async fn check_and_consume(
        &self,
        key: &str,
        quota: baukit_ratelimit::Quota,
    ) -> Result<baukit_ratelimit::RateLimitDecision, baukit_ratelimit::RateLimitStoreError> {
        match self {
            Self::Memory(store) => store.check_and_consume(key, quota).await,
            Self::Fixed(store) => store.check_and_consume(key, quota).await,
        }
    }
}
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    collections::BTreeMap,
    error::Error,
    sync::{Arc, Mutex},
};
use tokio::net::TcpListener;
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;
#[path = "support/delivery_probe.rs"]
mod delivery_probe;
#[path = "support/erasure.rs"]
mod erasure;
#[path = "support/foreign_link.rs"]
mod foreign_link;
#[path = "support/lent_transaction.rs"]
mod lent_transaction;
#[cfg(feature = "trace-validation")]
#[path = "support/link_trace.rs"]
mod link_trace;
#[path = "support/lost_link.rs"]
mod lost_link;

#[derive(Default)]
struct Applier {
    calls: Mutex<Vec<(Uuid, RewardMode, bool)>>,
    invalid: bool,
}
impl SuiteEventApplier for Applier {
    async fn apply(
        &self,
        tx: &mut sqlx::PgConnection,
        event: SuiteApplyEvent<'_>,
    ) -> Result<AppliedOutcome, SuiteStoreError> {
        let present: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM suite_inbound_events WHERE link_id=$1 AND event_id=$2)",
        )
        .bind(event.link.id)
        .bind(&event.envelope.event_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| SuiteStoreError::Storage(e.to_string()))?;
        assert!(present);
        sqlx::query("INSERT INTO applied_events(owner_id,event_id,replay,reward_mode,payload) VALUES($1,$2,$3,$4,$5)")
            .bind(event.owner_id).bind(&event.envelope.event_id).bind(event.replay).bind(event.reward_mode.as_str()).bind(serde_json::Value::Object(event.payload.as_map().clone()))
            .execute(&mut *tx).await.map_err(|error| SuiteStoreError::Storage(error.to_string()))?;
        if self.invalid {
            return Err(SuiteStoreError::InvalidData(
                "corrupt applier data".to_owned(),
            ));
        }
        self.calls.lock().expect("valid test value").push((
            event.owner_id,
            event.link.reward_mode,
            event.replay,
        ));
        Ok(AppliedOutcome {
            outcome: if event.replay {
                AppliedOutcomeStatus::NoRule
            } else {
                AppliedOutcomeStatus::Granted
            },
            ledger_entry_id: (!event.replay).then(|| "recorded-ledger".to_owned()),
        })
    }
}
async fn seal_link_secret(
    pool: &PgPool,
    scope_id: Uuid,
    secret: Vec<u8>,
) -> Result<EncryptedPayload, Box<dyn Error>> {
    let keys = ring::postgres_keys(pool)?.active_keys().await?;
    let secrets = CredentialSecrets::new().with("link_secret", secret)?;
    let mut sealed = keys.cipher().seal_record(scope_id, &secrets)?;
    let field = sealed.fields.remove("link_secret").ok_or("no field")?;
    Ok(EncryptedPayload {
        ciphertext: field.ciphertext,
        nonce: field.nonce,
        ring: keys.ring().to_string(),
        key_version: sealed.key_version,
        record_id: sealed.record_id,
    })
}

fn registry(own: &str, peer: &str, own_port: u16, peer_port: u16) -> Arc<PeerRegistry> {
    Arc::new(
        PeerRegistry::new(
            own,
            PEERS,
            PeerRegistrySettings::default()
                .with_public_urls(
                    format!("http://127.0.0.1:{own_port}/api/v1"),
                    format!("http://127.0.0.1:{own_port}"),
                )
                .with_peer(
                    peer,
                    PeerUrls::new(
                        format!("http://127.0.0.1:{peer_port}/api/v1"),
                        format!("http://127.0.0.1:{peer_port}"),
                    ),
                )
                .with_allow_loopback(true),
        )
        .expect("valid test value"),
    )
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let mut r = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header("content-type", "application/json");
    if let Some(token) = token {
        r = r.header("authorization", format!("Bearer {token}"))
    }
    let response = app
        .clone()
        .oneshot(r.body(Body::from(serde_json::to_vec(&body)?))?)
        .await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), SUITE_MAX_BODY_BYTES).await?;
    Ok((
        status,
        if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        },
    ))
}

async fn user(pool: &PgPool, name: &str) -> Result<Uuid, Box<dyn Error>> {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO users(id,email,username,display_name) VALUES($1,$2,$3,$3)")
        .bind(id)
        .bind(format!("{name}@example.test"))
        .bind(name)
        .execute(pool)
        .await?;
    Ok(id)
}

fn query(url: &str, key: &str) -> String {
    Url::parse(url)
        .expect("valid test value")
        .query_pairs()
        .find(|(k, _)| k == key)
        .expect("valid test value")
        .1
        .into_owned()
}

async fn secret(pool: &PgPool, link: &SuiteLink) -> Vec<u8> {
    opened(pool, link.id, "link_secret", &link.secret)
        .await
        .expect("the link secret opens")
}

async fn opened(
    pool: &PgPool,
    scope_id: Uuid,
    name: &str,
    sealed: &EncryptedPayload,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let field = EncryptedField {
        ciphertext: sealed.ciphertext.clone(),
        nonce: sealed.nonce.clone(),
    };
    let keys = ring::postgres_keys(pool)?
        .keys_for(sealed.key_version)
        .await?
        .ok_or("the key of the row is gone")?;
    let secrets = keys.cipher().open_record(&SealedCredentials {
        scope_id,
        record_id: sealed.record_id,
        key_version: sealed.key_version,
        fields: BTreeMap::from([(name.to_owned(), field)]),
    })?;
    Ok(secrets.get(name).ok_or("missing field")?.to_vec())
}

fn registry_with_hebkit() -> Result<Arc<PeerRegistry>, Box<dyn Error>> {
    let mut peers: Value = serde_json::from_str(PEERS)?;
    let mut hebkit = peers["peers"][1].clone();
    hebkit["id"] = json!("hebkit");
    hebkit["scheme"] = json!("hebkit");
    hebkit["displayName"] = json!("Hebkit");
    peers["peers"].as_array_mut().expect("peers").push(hebkit);
    let urls = |port| {
        PeerUrls::new(
            format!("http://127.0.0.1:{port}/api/v1"),
            format!("http://127.0.0.1:{port}"),
        )
    };
    Ok(Arc::new(PeerRegistry::new(
        "alpha",
        &peers.to_string(),
        PeerRegistrySettings::default()
            .with_public_urls("http://127.0.0.1:12340/api/v1", "http://127.0.0.1:12340")
            .with_peer("beta", urls(12341))
            .with_peer("hebkit", urls(12342))
            .with_allow_loopback(true),
    )?))
}

async fn authorizer_fixture()
-> Result<(common::TestDatabase, Arc<SuiteContext>, Uuid), Box<dyn Error>> {
    let db = common::postgres_database().await?;
    let owner = user(&db.pool, "suite-owner").await?;
    let context = make_context(&db.pool, registry_with_hebkit()?);
    Ok((db, context, owner))
}

async fn exchange_link(
    service: &SuiteLinkService,
    owner: Uuid,
    suite_subject: Option<String>,
    peer_subject: Option<String>,
) -> Result<(SuiteLink, ExchangeRequest), Box<dyn Error>> {
    let verifier = URL_SAFE_NO_PAD.encode([9u8; 32]);
    let authorization = service
        .authorize(
            SuiteUser {
                id: owner,
                suite_subject,
                display_name: None,
            },
            AuthorizationRequest {
                client: "beta".to_owned(),
                state: verifier.clone(),
                code_challenge: pkce_challenge(&verifier)?,
                hint: None,
                automatic: false,
            },
            Timestamp::now(),
        )
        .in_system_scope()
        .await?;
    let request = ExchangeRequest {
        client: "beta".to_owned(),
        code: query(&authorization.redirect_url, "code"),
        code_verifier: verifier.clone(),
        initiator_link_id: Uuid::now_v7(),
        link_secret: URL_SAFE_NO_PAD.encode(Uuid::now_v7().as_bytes().repeat(2)),
        initiator_subject: "remote".to_owned(),
        initiator_suite_subject: peer_subject,
        initiator_display_name: None,
    };
    let response = service.exchange(request.clone(), Timestamp::now()).await?;
    Ok((service.get(owner, response.link_id).await?, request))
}

async fn authorize_on_peer(
    b: &Router,
    b_token: &str,
    http: &reqwest::Client,
    authorize: &str,
) -> Result<(String, String), Box<dyn Error>> {
    let state = query(authorize, "state");
    let challenge = query(authorize, "code_challenge");
    let (status, preview) = call(
        b,
        "GET",
        "/suite/authorizations/preview?client=alpha",
        Some(b_token),
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(!preview["autoApprove"].as_bool().expect("valid test value"));
    let (status, authorized) = call(
        b,
        "POST",
        "/suite/authorizations",
        Some(b_token),
        json!({"client":"alpha","state":state,"codeChallenge":challenge}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let callback = authorized["redirectUrl"]
        .as_str()
        .expect("valid test value");
    let response = http.get(callback).send().await?;
    assert_eq!(response.status(), 303);
    let location = response.headers()["location"].to_str()?;
    assert_eq!(query(location, "state"), "client nonce");
    let code = query(location, "code");
    let request = query(location, "request");
    Ok((code, request))
}

async fn complete_twice_concurrently(
    a: &Router,
    a_token: &str,
    b_token: &str,
    pool: &PgPool,
    request: &str,
    code: &str,
) -> Result<Value, Box<dyn Error>> {
    let wrong = call(
        a,
        "POST",
        &format!("/suite/links/requests/{request}/complete"),
        Some(b_token),
        json!({"code":code}),
    )
    .await?;
    assert_eq!(wrong.0, StatusCode::NOT_FOUND);
    assert_eq!(wrong.1["error"]["code"], "not_found");
    let complete_path = format!("/suite/links/requests/{request}/complete");
    let (first, concurrent) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(
            call(
                a,
                "POST",
                &complete_path,
                Some(a_token),
                json!({"code":code})
            ),
            call(
                a,
                "POST",
                &complete_path,
                Some(a_token),
                json!({"code":code})
            )
        )
    })
    .await?;
    let (status, completed) = first?;
    assert_eq!(concurrent?, (status, completed.clone()));
    assert_eq!(status, StatusCode::CREATED, "{completed}");
    let retained: (bool, bool, bool, bool) = sqlx::query_as(
        "SELECT initiator_link_id IS NULL, secret_ciphertext IS NULL, secret_nonce IS NULL,
             secret_key_version IS NULL FROM suite_link_requests WHERE id=$1",
    )
    .bind(Uuid::parse_str(request)?)
    .fetch_one(pool)
    .await?;
    assert_eq!(retained, (true, true, true, true));
    let retry = call(
        a,
        "POST",
        &format!("/suite/links/requests/{request}/complete"),
        Some(a_token),
        json!({"code":code}),
    )
    .await?;
    assert_eq!(retry.0, StatusCode::CREATED);
    assert_eq!(retry.1, completed);
    Ok(completed)
}

async fn assert_old_links_revoked(
    a_context: &SuiteContext,
    b_context: &SuiteContext,
    old_a: Uuid,
    old_b: Uuid,
) -> TestResult {
    assert_eq!(
        a_context
            .store
            .find_link(old_a)
            .await?
            .expect("valid test value")
            .status,
        LinkStatus::Revoked
    );
    assert_eq!(
        b_context
            .store
            .find_link(old_b)
            .await?
            .expect("valid test value")
            .status,
        LinkStatus::Revoked
    );
    Ok(())
}

async fn assert_delete_is_idempotent(
    a: &Router,
    a_token: &str,
    pool: &PgPool,
    a_id: Uuid,
) -> TestResult {
    assert_eq!(
        call(
            a,
            "DELETE",
            &format!("/suite/links/{a_id}"),
            Some(a_token),
            Value::Null
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM job_outbox WHERE job_type='suite.links.revoke' AND payload->>'link_id'=$1").bind(a_id.to_string()).fetch_one(pool).await?;
    assert_eq!(
        call(
            a,
            "DELETE",
            &format!("/suite/links/{a_id}"),
            Some(a_token),
            Value::Null
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    let after: i64 = sqlx::query_scalar("SELECT count(*) FROM job_outbox WHERE job_type='suite.links.revoke' AND payload->>'link_id'=$1").bind(a_id.to_string()).fetch_one(pool).await?;
    assert_eq!(before, after);
    Ok(())
}

async fn assert_mirrored_links(
    pool: &PgPool,
    a_link: &SuiteLink,
    b_link: &SuiteLink,
    a_user: Uuid,
    b_user: Uuid,
) {
    assert_eq!(a_link.role, LinkRole::Initiator);
    assert_eq!(b_link.role, LinkRole::Authorizer);
    assert_eq!(a_link.remote_subject, b_user.to_string());
    assert_eq!(b_link.remote_subject, a_user.to_string());
    assert_eq!(a_link.remote_display_name.as_deref(), Some("suite-b"));
    assert_eq!(b_link.remote_display_name.as_deref(), Some("suite-a"));
    assert_eq!(secret(pool, a_link).await, secret(pool, b_link).await);
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn two_routers_link_both_roles_reconnect_relay_and_disconnect() -> TestResult {
    let db = common::postgres_database().await?;
    let pool = &db.pool;
    let a_user = user(pool, "suite-a").await?;
    let b_user = user(pool, "suite-b").await?;
    let a_token = common::TestTokenIssuer::new().user_token(a_user)?;
    let b_token = common::TestTokenIssuer::new().user_token(b_user)?;
    let a_listener = TcpListener::bind("127.0.0.1:0").await?;
    let b_listener = TcpListener::bind("127.0.0.1:0").await?;
    let a_port = a_listener.local_addr()?.port();
    let b_port = b_listener.local_addr()?.port();
    let a_context = make_context(pool, registry("alpha", "beta", a_port, b_port));
    let b_context = make_context(pool, registry("beta", "alpha", b_port, a_port));
    let a_api = module(pool, Arc::clone(&a_context), Arc::new(Applier::default()));
    let b_api = module(pool, Arc::clone(&b_context), Arc::new(Applier::default()));
    let a = common::app_with_suite(pool, Arc::clone(&a_api));
    let b = common::app_with_suite(pool, Arc::clone(&b_api));
    let a_server = tokio::spawn({
        let a = a.clone();
        async move { axum::serve(a_listener, a).await }
    });
    let b_server = tokio::spawn({
        let b = b.clone();
        async move { axum::serve(b_listener, b).await }
    });
    let http = baukit_test::test_http_client()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut old_links = None;
    for attempt in 0..2 {
        let (status,start)=call(&a,"POST","/suite/links",Some(&a_token),json!({"peerApp":"beta","returnUrl":format!("http://127.0.0.1:{a_port}/suite/linked"),"stateNonce":"client nonce"}))
        .await?;
        assert_eq!(status, StatusCode::CREATED);
        let authorize = start["authorizeUrl"].as_str().expect("valid test value");
        let (code, request) = authorize_on_peer(&b, &b_token, &http, authorize).await?;
        let completed =
            complete_twice_concurrently(&a, &a_token, &b_token, pool, &request, &code).await?;
        let complete_path = format!("/suite/links/requests/{request}/complete");
        let a_id = Uuid::parse_str(completed["id"].as_str().expect("valid test value"))?;
        let a_link = a_api.get(a_user, a_id).await?.link;
        let b_link = b_api.get(b_user, a_link.remote_link_id).await?.link;
        assert_mirrored_links(&db.pool, &a_link, &b_link, a_user, b_user).await;
        if let Some((old_a, old_b)) = old_links {
            assert_old_links_revoked(&a_context, &b_context, old_a, old_b).await?;
        }
        old_links = Some((a_link.id, b_link.id));
        if attempt == 1 {
            assert_delete_is_idempotent(&a, &a_token, pool, a_id).await?;
            assert_eq!(
                call(
                    &a,
                    "POST",
                    &complete_path,
                    Some(&a_token),
                    json!({"code":code})
                )
                .await?
                .0,
                StatusCode::NOT_FOUND
            );
            let delivery = SuiteDeliveryService::new(Arc::clone(&a_context));
            assert_eq!(
                delivery
                    .revoke(SuiteRevokeJobV1::new(a_id), Timestamp::now())
                    .await?,
                DeliveryAction::Delivered
            );
            assert_eq!(
                b_api.get(b_user, b_link.id).await?.link.status,
                LinkStatus::Revoked
            );
        }
    }
    a_server.abort();
    b_server.abort();
    Ok(())
}

async fn assert_fixture_errors(
    service: &SuiteLinkService,
    owner: Uuid,
    fixture: &Value,
) -> TestResult {
    for vector in fixture["errors"].as_array().expect("valid test value") {
        if vector["name"] == "unknown-peer" {
            assert_eq!(
                service
                    .preview(
                        SuiteUser {
                            id: owner,
                            suite_subject: None,
                            display_name: None
                        },
                        vector["request"]["client"]
                            .as_str()
                            .expect("valid test value")
                            .to_owned(),
                        None,
                        None,
                    )
                    .await
                    .expect_err("rejected input")
                    .code(),
                vector["error"].as_str().expect("valid test value")
            );
        } else if vector["name"] == "invalid-return-url" {
            let start: LinkStartRequest = serde_json::from_value(vector["request"].clone())?;
            assert_eq!(
                service
                    .start(
                        SuiteUser {
                            id: owner,
                            suite_subject: None,
                            display_name: None
                        },
                        start,
                        Timestamp::now()
                    )
                    .in_system_scope()
                    .await
                    .expect_err("rejected input")
                    .code(),
                vector["error"].as_str().expect("valid test value")
            );
        }
    }
    Ok(())
}

async fn assert_exchange_retry_rejects_changed_requests(
    service: &SuiteLinkService,
    owner: Uuid,
) -> TestResult {
    let (link, mut request) = exchange_link(
        service,
        owner,
        Some("one|person".to_owned()),
        Some("two|person".to_owned()),
    )
    .await?;
    assert!(link.suite_subject.is_none());
    let retry = service.exchange(request.clone(), Timestamp::now()).await?;
    assert_eq!(retry.link_id, link.id);
    request.initiator_link_id = Uuid::now_v7();
    assert_eq!(
        service
            .exchange(request.clone(), Timestamp::now())
            .await
            .expect_err("rejected input")
            .code(),
        "suite_code_invalid"
    );
    request.code_verifier = URL_SAFE_NO_PAD.encode([10u8; 32]);
    assert_eq!(
        service
            .exchange(request, Timestamp::now())
            .await
            .expect_err("rejected input")
            .code(),
        "suite_code_invalid"
    );
    Ok(())
}

async fn assert_account_hint_matching(service: &SuiteLinkService, u: &SuiteUser) -> TestResult {
    let mismatched = service
        .preview(
            u.clone(),
            "beta".to_owned(),
            Some(hint_for("one|other")),
            Some("one".to_owned()),
        )
        .await?;
    assert!(mismatched.hint_mismatch);
    let verifier = URL_SAFE_NO_PAD.encode([11u8; 32]);
    let issued = service
        .authorize(
            u.clone(),
            AuthorizationRequest {
                client: "beta".to_owned(),
                state: verifier.clone(),
                code_challenge: pkce_challenge(&verifier)?,
                hint: Some(hint_for("one|person")),
                automatic: true,
            },
            Timestamp::now(),
        )
        .in_system_scope()
        .await?;
    let mut request = ExchangeRequest {
        client: "beta".to_owned(),
        code: query(&issued.redirect_url, "code"),
        code_verifier: verifier.clone(),
        initiator_link_id: Uuid::now_v7(),
        link_secret: verifier,
        initiator_subject: "remote".to_owned(),
        initiator_suite_subject: None,
        initiator_display_name: None,
    };
    assert_eq!(
        service
            .exchange(request.clone(), Timestamp::now())
            .await
            .expect_err("rejected input")
            .code(),
        "suite_link_account_mismatch"
    );
    request.initiator_suite_subject = Some("one|other".to_owned());
    assert_eq!(
        service
            .exchange(request.clone(), Timestamp::now())
            .await
            .expect_err("rejected input")
            .code(),
        "suite_link_account_mismatch"
    );
    request.initiator_suite_subject = Some("one|person".to_owned());
    let created = service.exchange(request.clone(), Timestamp::now()).await?;
    assert_eq!(created.suite_subject, Some("one|person".to_owned()));
    assert_eq!(
        service
            .exchange(request, Timestamp::now() + SignedDuration::from_secs(61))
            .await
            .expect_err("rejected input")
            .code(),
        "suite_code_invalid"
    );
    Ok(())
}

async fn assert_invalid_nonces_store_nothing(
    service: &SuiteLinkService,
    u: &SuiteUser,
    start: &LinkStartRequest,
    pool: &PgPool,
) -> TestResult {
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM suite_link_requests")
        .fetch_one(pool)
        .await?;
    for nonce in ["", "invalid\nnonce", &"x".repeat(129)] {
        let invalid = LinkStartRequest {
            state_nonce: nonce.into(),
            ..start.clone()
        };
        assert_eq!(
            service
                .start(u.clone(), invalid, Timestamp::now())
                .in_system_scope()
                .await
                .expect_err("nonce")
                .code(),
            "suite_payload_invalid"
        );
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM suite_link_requests")
            .fetch_one(pool)
            .await?,
        before
    );
    Ok(())
}

fn now() -> Timestamp {
    Timestamp::now()
}

async fn assert_start_supersedes_prepared_exchange(
    service: &SuiteLinkService,
    c: &SuiteContext,
    u: &SuiteUser,
    start: &LinkStartRequest,
    pool: &PgPool,
) -> Result<LinkStartResponse, Box<dyn Error>> {
    let other_owner = user(pool, "supersession-other").await?;
    let untouched_owner = service
        .start(
            SuiteUser {
                id: other_owner,
                ..SuiteUser::default()
            },
            start.clone(),
            Timestamp::now(),
        )
        .in_system_scope()
        .await?;
    let untouched_peer = service
        .start(
            u.clone(),
            LinkStartRequest {
                peer_app: "hebkit".into(),
                ..start.clone()
            },
            Timestamp::now(),
        )
        .in_system_scope()
        .await?;
    let first = service
        .start(u.clone(), start.clone(), now())
        .in_system_scope()
        .await?;
    let prepared = PreparedExchange {
        link_id: Uuid::now_v7(),
        secret: seal_link_secret(pool, first.request_id, vec![9_u8; 32]).await?,
    };
    let mut tx = c.store.begin_transaction().in_system_scope().await?;
    c.store
        .prepare_exchange_in_transaction(&mut tx, first.request_id, u.id, &prepared)
        .await?;
    c.store.commit_transaction(tx).await?;
    let second = service
        .start(u.clone(), start.clone(), now())
        .in_system_scope()
        .await?;
    for untouched in [untouched_owner.request_id, untouched_peer.request_id] {
        let open: bool =
            sqlx::query_scalar("SELECT consumed_at IS NULL FROM suite_link_requests WHERE id=$1")
                .bind(untouched)
                .fetch_one(pool)
                .await?;
        assert!(open, "supersession changed another owner or peer");
    }
    let cleared: bool = sqlx::query_scalar(
        "SELECT consumed_at IS NOT NULL AND initiator_link_id IS NULL AND \
         secret_ciphertext IS NULL AND secret_nonce IS NULL AND secret_key_version IS NULL AND secret_ring IS NULL \
         FROM suite_link_requests WHERE id=$1",
    )
    .bind(first.request_id)
    .fetch_one(pool)
    .await?;
    assert!(
        cleared,
        "supersession must discard the prepared exchange secret"
    );
    assert_eq!(
        service
            .complete(
                u.clone(),
                first.request_id,
                "code".to_owned(),
                Timestamp::now()
            )
            .in_system_scope()
            .await
            .expect_err("rejected input")
            .code(),
        "suite_code_invalid"
    );
    Ok(second)
}

async fn assert_callbacks_and_starts_reject_bad_input(
    service: &SuiteLinkService,
    u: &SuiteUser,
    start: LinkStartRequest,
    second: &LinkStartResponse,
) -> TestResult {
    for wrong_source in ["unknown", "hebkit"] {
        let bad = service
            .callback(
                LinkCallbackQuery {
                    state: Some(query(&second.authorize_url, "state")),
                    from: Some(wrong_source.to_owned()),
                    code: Some("code".to_owned()),
                    error: None,
                },
                Timestamp::now(),
            )
            .await?;
        assert_eq!(query(&bad.location, "status"), "failed");
        assert_eq!(query(&bad.location, "code"), "suite_code_invalid");
    }
    let expired = service
        .callback(
            LinkCallbackQuery {
                state: Some(query(&second.authorize_url, "state")),
                from: Some("beta".to_owned()),
                code: Some("code".to_owned()),
                error: None,
            },
            Timestamp::now() + SignedDuration::from_mins(11),
        )
        .await?;
    assert_eq!(query(&expired.location, "status"), "failed");
    let mut bad_start = start.clone();
    bad_start.peer_app = "unknown".to_owned();
    assert_eq!(
        service
            .start(u.clone(), bad_start, Timestamp::now())
            .in_system_scope()
            .await
            .expect_err("rejected input")
            .code(),
        "suite_peer_unknown"
    );
    let mut bad_start = start;
    bad_start.return_url = "https://evil.example/suite/linked".to_owned();
    assert_eq!(
        service
            .start(u.clone(), bad_start, Timestamp::now())
            .in_system_scope()
            .await
            .expect_err("rejected input")
            .code(),
        "suite_return_url_invalid"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn codes_subjects_supersession_and_expiry_follow_fixtures() -> TestResult {
    let (db, c, owner) = authorizer_fixture().await?;
    let service = SuiteLinkService::new(Arc::clone(&c));
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../fixtures/suite-events/v1/link-protocol.json"
    ))?;
    assert_fixture_errors(&service, owner, &fixture).await?;
    assert_exchange_retry_rejects_changed_requests(&service, owner).await?;
    let u = SuiteUser {
        id: owner,
        suite_subject: Some("one|person".to_owned()),
        display_name: None,
    };
    assert_account_hint_matching(&service, &u).await?;
    let start = LinkStartRequest {
        peer_app: "beta".to_owned(),
        return_url: "http://127.0.0.1:12340/suite/linked".to_owned(),
        state_nonce: "nonce".to_owned(),
    };
    assert_invalid_nonces_store_nothing(&service, &u, &start, &db.pool).await?;
    let second =
        assert_start_supersedes_prepared_exchange(&service, &c, &u, &start, &db.pool).await?;
    assert_callbacks_and_starts_reject_bad_input(&service, &u, start, &second).await?;
    let linked_replays: i64 =
        sqlx::query_scalar("SELECT count(*) FROM suite_links WHERE last_replay_at IS NOT NULL")
            .fetch_one(&db.pool)
            .await?;
    assert_eq!(linked_replays, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn link_start_state_comes_from_the_context_secret_rng() -> TestResult {
    const SEED: u64 = 0x5eed;
    let db = common::postgres_database().await?;
    let owner = user(&db.pool, "seeded-owner").await?;
    let context = make_seeded_context(
        &db.pool,
        registry_with_hebkit()?,
        TestPeer::Http(Box::new(ReqwestSuitePeerClient::new(true)?)),
        SeededSecretRng::with_seed(SEED),
    );
    let started = SuiteLinkService::new(context)
        .start(
            SuiteUser {
                id: owner,
                ..SuiteUser::default()
            },
            LinkStartRequest {
                peer_app: "beta".to_owned(),
                return_url: "http://127.0.0.1:12340/suite/linked".to_owned(),
                state_nonce: "nonce".to_owned(),
            },
            Timestamp::now(),
        )
        .in_system_scope()
        .await?;
    let mut expected = [0_u8; 32];
    SeededSecretRng::with_seed(SEED).fill_secret(&mut expected)?;
    let state = url::Url::parse(&started.authorize_url)?
        .query_pairs()
        .find_map(|(key, value)| (key == "state").then(|| value.into_owned()))
        .ok_or("authorize URL has no state")?;
    assert_eq!(
        state,
        base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, expected)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn exchange_client_length_is_bounded_before_peer_lookup() -> TestResult {
    let (db, context, _) = authorizer_fixture().await?;
    let app = common::app_with_suite(
        &db.pool,
        module(&db.pool, context, Arc::new(Applier::default())),
    );
    let token = URL_SAFE_NO_PAD.encode([9_u8; 32]);
    for length in [
        SUITE_MAX_PEER_ID_CHARACTERS - 1,
        SUITE_MAX_PEER_ID_CHARACTERS,
        SUITE_MAX_PEER_ID_CHARACTERS + 1,
    ] {
        let (status, body) = call(
            &app,
            "POST",
            "/suite/links/exchange",
            None,
            json!({
                "client": "é".repeat(length),
                "code": token,
                "codeVerifier": token,
                "initiatorLinkId": Uuid::now_v7(),
                "linkSecret": token,
                "initiatorSubject": "remote"
            }),
        )
        .await?;
        let (expected_status, expected_code) = if length > SUITE_MAX_PEER_ID_CHARACTERS {
            (StatusCode::UNPROCESSABLE_ENTITY, "suite_payload_invalid")
        } else {
            (StatusCode::BAD_REQUEST, "suite_peer_unknown")
        };
        assert_eq!(status, expected_status);
        assert_eq!(body["error"]["code"], expected_code);
    }
    Ok(())
}

async fn assert_enqueue_rolls_back_and_dedupes(
    c: &SuiteContext,
    outbox: &PostgresSuiteEventOutbox<Identities>,
    owner: Uuid,
    event: &SuiteEvent,
    pool: &PgPool,
) -> TestResult {
    let mut tx = c.store.begin_transaction().in_system_scope().await?;
    assert_eq!(
        outbox
            .enqueue_in_transaction(&mut tx, owner, std::slice::from_ref(event))
            .await?,
        1
    );
    tx.rollback().await?;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM job_outbox WHERE job_type='suite.events.deliver'")
            .fetch_one(pool)
            .await?;
    assert_eq!(count, 0);
    let mut tx = c.store.begin_transaction().in_system_scope().await?;
    assert_eq!(
        outbox
            .enqueue_in_transaction(&mut tx, owner, std::slice::from_ref(event))
            .await?,
        1
    );
    assert_eq!(
        outbox
            .enqueue_in_transaction(&mut tx, owner, std::slice::from_ref(event))
            .await?,
        0
    );
    c.store.commit_transaction(tx).await?;
    let payload: Value =
        sqlx::query_scalar("SELECT payload FROM job_outbox WHERE job_type='suite.events.deliver'")
            .fetch_one(pool)
            .await?;
    assert_eq!(payload["envelope"]["payload"]["xp"], 17);
    assert_eq!(payload["envelope"]["userId"], owner.to_string());
    Ok(())
}

async fn assert_xp_shared_only_when_both_preferences_allow(
    c: &Arc<SuiteContext>,
    owner: Uuid,
    link_id: Uuid,
    pool: &PgPool,
) -> TestResult {
    for (index, (global, per_link)) in [(true, false), (false, true), (false, false)]
        .into_iter()
        .enumerate()
    {
        c.store
            .update_preferences(owner, link_id, Some(per_link), None, Timestamp::now())
            .in_system_scope()
            .await?;
        let outbox = make_outbox(pool.clone(), &Arc::clone(c), global);
        let event = activity(2, Some(9));
        let mut event = event;
        event.natural_key = (Timestamp::now()
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .date()
            - SignedDuration::from_hours(24 * i64::try_from(index)? + 1))
        .to_string();
        let mut tx = c.store.begin_transaction().in_system_scope().await?;
        outbox
            .enqueue_in_transaction(&mut tx, owner, &[event])
            .await?;
        c.store.commit_transaction(tx).await?;
    }
    let xp_jobs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM job_outbox WHERE payload->'envelope'->'payload' ? 'xp'",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(xp_jobs, 1);
    Ok(())
}

async fn assert_permanent_failures_disable_delivery(
    c: &SuiteContext,
    service: &SuiteLinkService,
    jobs: &PostgresJobStore,
    owner: Uuid,
    link_id: Uuid,
    pool: &PgPool,
) -> TestResult {
    for n in 0..20 {
        let job = jobs
            .enqueue(NewJob::new(
                SUITE_EVENTS_DELIVER_JOB_TYPE,
                json!({"link_id":link_id,"n":n}),
                1,
            ))
            .await?
            .job;
        sqlx::query("UPDATE job_outbox
            SET status='failed',last_error='suite_rejected',failure_reason='permanent',updated_at=now()
            WHERE id=$1")
        .bind(job.id)
        .execute(pool)
        .await?;
        c.store
            .record_delivery(owner, link_id, DeliveryAction::Rejected, Timestamp::now())
            .await?;
    }
    let deliveries = c.store.deliveries(owner, link_id, 20).await?;
    assert_eq!(deliveries.len(), 20);
    assert!(
        deliveries
            .iter()
            .all(|delivery| delivery.event_type.is_none()
                && delivery.status == "failed"
                && delivery.last_error_code.as_deref() == Some("suite_rejected"))
    );
    let disabled = service.get(owner, link_id).await?;
    assert_eq!(disabled.consecutive_failures, SUITE_CIRCUIT_FAILURES);
    assert_eq!(disabled.delivery_health, DeliveryHealth::Disabled);
    assert!(
        disabled
            .next_probe_at
            .is_some_and(|at| at > Timestamp::now())
    );
    Ok(())
}

/// The `Unauthorized` delivery before this call counted as the first failure.
async fn assert_attention_failures_escalate(
    c: &SuiteContext,
    service: &SuiteLinkService,
    jobs: &PostgresJobStore,
    owner: Uuid,
    link_id: Uuid,
    pool: &PgPool,
) -> TestResult {
    for n in 2..=SUITE_CIRCUIT_FAILURES {
        let job = jobs
            .enqueue(NewJob::new(
                SUITE_EVENTS_DELIVER_JOB_TYPE,
                json!({"link_id":link_id,"attention_failure":n}),
                1,
            ))
            .await?
            .job;
        sqlx::query("UPDATE job_outbox SET status='failed',last_error='suite_rejected',failure_reason='permanent',updated_at=now() WHERE id=$1")
            .bind(job.id).execute(pool).await?;
        c.store
            .record_delivery(owner, link_id, DeliveryAction::Rejected, Timestamp::now())
            .await?;
        let link = service.get(owner, link_id).await?;
        assert_eq!(link.status, LinkStatus::NeedsAttention);
        assert_eq!(link.consecutive_failures, n);
        assert_eq!(
            link.delivery_health,
            if n < SUITE_CIRCUIT_FAILURES {
                DeliveryHealth::NeedsAttention
            } else {
                DeliveryHealth::Disabled
            }
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn outbox_rollbacks_xp_signatures_retry_and_terminal_health() -> TestResult {
    let (db, c, owner) = authorizer_fixture().await?;
    let service = SuiteLinkService::new(Arc::clone(&c));
    let (link, _) = exchange_link(&service, owner, None, None).await?;
    let outbox = make_outbox(db.pool.clone(), &Arc::clone(&c), true);
    let event = activity(3, Some(17));
    let mut event = event;
    event.natural_key = (Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date())
    .to_string();
    assert_enqueue_rolls_back_and_dedupes(&c, &outbox, owner, &event, &db.pool).await?;
    assert_xp_shared_only_when_both_preferences_allow(&c, owner, link.id, &db.pool).await?;
    c.store
        .record_delivery(
            link.user_id,
            link.id,
            DeliveryAction::Unauthorized,
            Timestamp::now(),
        )
        .await?;
    assert_eq!(
        service.get(owner, link.id).await?.status,
        LinkStatus::NeedsAttention
    );
    sqlx::query("UPDATE suite_links SET status='active',delivery_health='healthy' WHERE id=$1")
        .bind(link.id)
        .execute(&db.pool)
        .await?;
    let jobs = PostgresJobStore::new(db.pool.clone());
    assert_permanent_failures_disable_delivery(&c, &service, &jobs, owner, link.id, &db.pool)
        .await?;
    let mut tx = c.store.begin_transaction().in_system_scope().await?;
    assert_eq!(
        outbox
            .enqueue_in_transaction(&mut tx, owner, &[event])
            .await?,
        0
    );
    tx.rollback().await?;
    assert_eq!(
        service
            .reenable(owner, link.id, Timestamp::now())
            .in_system_scope()
            .await?
            .consecutive_failures,
        0
    );
    c.store
        .record_delivery(
            link.user_id,
            link.id,
            DeliveryAction::Unauthorized,
            Timestamp::now(),
        )
        .await?;
    assert_attention_failures_escalate(&c, &service, &jobs, owner, link.id, &db.pool).await?;
    assert_eq!(
        service
            .reenable(owner, link.id, Timestamp::now())
            .in_system_scope()
            .await
            .expect_err("rejected input")
            .code(),
        "not_found"
    );
    c.store
        .record_delivery(
            link.user_id,
            link.id,
            DeliveryAction::Revoked,
            Timestamp::now(),
        )
        .await?;
    assert_eq!(
        service.get(owner, link.id).await?.status,
        LinkStatus::Revoked
    );
    Ok(())
}

fn signed_inbound_request(
    now: jiff::Timestamp,
    id: Uuid,
    event: &EventEnvelope,
    key: &[u8],
) -> Result<Request<Body>, Box<dyn Error>> {
    let body = serde_json::to_vec(event)?;
    let signature = sign_webhook_hmac_sha256(key, now.as_second(), &event.event_id, &body);
    Ok(Request::builder()
        .method("POST")
        .uri(format!("/api/v1/suite/inbound/{id}"))
        .header("content-type", "application/json")
        .header("x-suite-source", "beta")
        .header("x-suite-delivery-id", &event.event_id)
        .header("x-suite-timestamp", now.as_second().to_string())
        .header("x-suite-signature", signature)
        .body(Body::from(body))?)
}

fn assert_only_known_link_keys_were_limited(
    limiter: &FixedWindowLimiter,
    links: &[(SuiteLink, Vec<u8>, EventEnvelope)],
) {
    let expected: Vec<_> = links
        .iter()
        .map(|(link, _, _)| {
            (
                format!("suite:inbound:{}", link.id),
                120,
                std::time::Duration::from_secs(60),
            )
        })
        .collect();
    assert_eq!(*limiter.calls.lock().expect("calls"), expected);
    assert!(
        !limiter
            .counts
            .lock()
            .expect("counts")
            .keys()
            .any(|key| key.starts_with("suite:inbound:unknown:"))
    );
}

async fn assert_unknown_ids_hit_their_own_limit(
    app: &Router,
    now: jiff::Timestamp,
    event: &EventEnvelope,
    key: &[u8],
) -> TestResult {
    for index in 0..=SUITE_INBOUND_UNKNOWN_LIMIT {
        let response = app
            .clone()
            .oneshot(signed_inbound_request(now, Uuid::now_v7(), event, key)?)
            .await?;
        if index < SUITE_INBOUND_UNKNOWN_LIMIT {
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            let body: Value = serde_json::from_slice(
                &axum::body::to_bytes(response.into_body(), SUITE_MAX_BODY_BYTES).await?,
            )?;
            assert_eq!(body["error"]["code"], "suite_signature_invalid");
        } else {
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            let retry_after = response.headers()["retry-after"].to_str()?.parse::<u64>()?;
            assert!((1..=SUITE_RATE_WINDOW_SECONDS).contains(&retry_after));
            let body: Value = serde_json::from_slice(
                &axum::body::to_bytes(response.into_body(), SUITE_MAX_BODY_BYTES).await?,
            )?;
            assert_eq!(body["error"]["code"], "rate_limited");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn inbound_limits_isolate_known_links_from_unknown_id_traffic() -> TestResult {
    let db = common::postgres_database().await?;
    let mut context = make_context(&db.pool, registry("alpha", "beta", 12340, 12341));
    // Hold the window fixed so database latency cannot replenish the test budget.
    let limiter = Arc::new(FixedWindowLimiter::default());
    Arc::get_mut(&mut context)
        .expect("valid test value")
        .limiter = TestLimiter::Fixed(Arc::<FixedWindowLimiter>::clone(&limiter));
    let service = SuiteLinkService::new(Arc::clone(&context));
    let applier = Arc::new(Applier::default());
    let app = common::app_with_suite(
        &db.pool,
        module(&db.pool, context, Arc::<Applier>::clone(&applier)),
    );
    let now = Timestamp::now();
    let mut envelope: EventEnvelope = activity(24, Some(24)).envelope("remote", "beta");
    envelope.event_type = "beta.activity.completed".into();
    envelope.user_id = "remote".to_owned();
    envelope.occurred_at = now;
    let mut links = Vec::new();
    for index in 0..25 {
        let owner = user(&db.pool, &format!("suite-inbound-rate-{index}")).await?;
        let (link, _) = exchange_link(&service, owner, None, None).await?;
        let key = secret(&db.pool, &link).await;
        envelope.event_id = Uuid::new_v5(
            &SUITE_EVENT_NAMESPACE,
            format!("peer-inbound-rate-{index}").as_bytes(),
        )
        .to_string();
        let response = app
            .clone()
            .oneshot(signed_inbound_request(now, link.id, &envelope, &key)?)
            .await?;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        links.push((link, key, envelope.clone()));
    }
    assert_only_known_link_keys_were_limited(&limiter, &links);
    assert_eq!(applier.calls.lock().expect("valid test value").len(), 25);
    let (link, key, mut event) = links[0].clone();
    assert_unknown_ids_hit_their_own_limit(&app, now, &event, &key).await?;
    event.event_id = Uuid::new_v5(&SUITE_EVENT_NAMESPACE, b"known-after-unknown-limit").to_string();
    let response = app
        .clone()
        .oneshot(signed_inbound_request(now, link.id, &event, &key)?)
        .await?;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(applier.calls.lock().expect("valid test value").len(), 26);
    for _ in 2..SUITE_INBOUND_LINK_LIMIT {
        let response = app
            .clone()
            .oneshot(signed_inbound_request(now, link.id, &event, &key)?)
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let response = app
        .clone()
        .oneshot(signed_inbound_request(now, link.id, &event, &key)?)
        .await?;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry_after = response.headers()["retry-after"].to_str()?.parse::<u64>()?;
    assert!((1..=SUITE_RATE_WINDOW_SECONDS).contains(&retry_after));
    let (other_link, other_key, other_event) = &links[1];
    let response = app
        .oneshot(signed_inbound_request(
            now,
            other_link.id,
            other_event,
            other_key,
        )?)
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(applier.calls.lock().expect("valid test value").len(), 26);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn receiving_signature_fixture_matrix_uses_raw_bytes() -> TestResult {
    let (db, c, owner) = authorizer_fixture().await?;
    let service = SuiteLinkService::new(Arc::clone(&c));
    let (link, _) = exchange_link(&service, owner, None, None).await?;
    let ingest = SuiteIngestService::new(c, Arc::new(Applier::default()));
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../fixtures/suite-events/v1/signature.json"
    ))?;
    for case in fixture["suiteCases"].as_array().expect("valid test value") {
        let secret = case["secret"].as_str().expect("valid test value");
        let sealed = seal_link_secret(&db.pool, link.id, secret.as_bytes().to_vec()).await?;
        sqlx::query("UPDATE suite_links SET secret_ciphertext=$2,secret_nonce=$3,secret_key_version=$4,secret_record_id=$5 WHERE id=$1").bind(link.id).bind(&sealed.ciphertext).bind(&sealed.nonce).bind(sealed.key_version).bind(sealed.record_id).execute(&db.pool).await?;
        let stamp = case["timestamp"]
            .as_i64()
            .expect("valid test value")
            .to_string();
        let headers = SignedHeaders::parse(
            [
                ("content-type", "application/json"),
                ("x-suite-source", "beta"),
                (
                    "x-suite-signature",
                    case["signature"].as_str().expect("valid test value"),
                ),
                ("x-suite-timestamp", stamp.as_str()),
                (
                    "x-suite-delivery-id",
                    case["deliveryId"].as_str().expect("valid test value"),
                ),
            ]
            .into_iter(),
        )?;
        let result = ingest
            .ingest(
                link.id,
                headers,
                case["body"]
                    .as_str()
                    .expect("valid test value")
                    .as_bytes()
                    .to_vec(),
                jiff::Timestamp::from_second(case["now"].as_i64().expect("valid test value"))
                    .expect("valid test value"),
            )
            .await
            .expect_err("rejected input");
        assert_eq!(
            result.code(),
            if case["expected"].as_bool().expect("valid test value") {
                "suite_payload_invalid"
            } else {
                "suite_signature_invalid"
            },
            "{}",
            case["name"]
        );
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM suite_inbound_events")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(count, 0);
    Ok(())
}

fn assert_deliveries_signed_with(
    received: &[baukit_test::ReceivedWebhookRequest],
    key: &[u8],
) -> TestResult {
    for request in received {
        assert_eq!(request.header("content-type"), Some("application/json"));
        assert_eq!(request.header("x-suite-source"), Some("alpha"));
        assert_eq!(request.header("x-suite-replay"), None);
        assert!(verify_webhook_hmac_sha256(
            [key],
            request
                .header("x-suite-timestamp")
                .expect("valid test value")
                .parse()?,
            request
                .header("x-suite-delivery-id")
                .expect("valid test value"),
            request.body(),
            request
                .header("x-suite-signature")
                .expect("valid test value")
        ));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn worker_retries_then_commits_delivery_and_health_with_its_lease() -> TestResult {
    use baukit_jobs::{WorkerConfig, WorkerRunner};
    use baukit_suite::adapters::jobs::SuiteJobHandler;
    let db = common::postgres_database().await?;
    let receiver = ScriptedWebhookReceiver::start().await?;
    receiver.push_response(ScriptedWebhookResponse::new(503));
    receiver.push_response(ScriptedWebhookResponse::success());
    let port = Url::parse(&receiver.url("/"))?
        .port()
        .expect("valid test value");
    let c = make_context(&db.pool, registry("alpha", "beta", 12340, port));
    let owner = user(&db.pool, "suite-worker").await?;
    let links = SuiteLinkService::new(Arc::clone(&c));
    let (link, _) = exchange_link(&links, owner, None, None).await?;
    let event = activity(1, Some(2));
    let mut event = event;
    event.natural_key = (Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date())
    .to_string();
    let mut tx = c.store.begin_transaction().in_system_scope().await?;
    c.outbox
        .enqueue_in_transaction(&mut tx, owner, &[event])
        .await?;
    c.store.commit_transaction(tx).await?;
    let shutdown = baukit_runtime::ShutdownToken::new(std::time::Duration::from_secs(5));
    let runner = WorkerRunner::new(
        Arc::new(PostgresJobStore::new(db.pool.clone())),
        Arc::new(SuiteJobHandler::new(Arc::new(SuiteDeliveryService::new(
            Arc::clone(&c),
        )))),
        WorkerConfig {
            queue: "suite-events",
            worker_id: "suite-test-worker".to_owned(),
            poll_interval: std::time::Duration::from_millis(10),
            retry_initial: std::time::Duration::from_millis(10),
            retry_max: std::time::Duration::from_millis(20),
            ..WorkerConfig::default()
        },
    )?;
    let task = tokio::spawn(runner.run(shutdown.clone()));
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let status: String = sqlx::query_scalar(
                "SELECT status FROM job_outbox WHERE job_type='suite.events.deliver'",
            )
            .fetch_one(&db.pool)
            .await?;
            if status == "succeeded" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Ok::<(), sqlx::Error>(())
    })
    .await??;
    shutdown.trigger();
    task.await??;
    let attempts: i32 =
        sqlx::query_scalar("SELECT attempts FROM job_outbox WHERE job_type='suite.events.deliver'")
            .fetch_one(&db.pool)
            .await?;
    assert_eq!(attempts, 2);
    let received = receiver.received_requests();
    assert_eq!(received.len(), 2);
    assert_eq!(received[0].body(), received[1].body());
    let key = secret(&db.pool, &link).await;
    assert_deliveries_signed_with(&received, &key)?;
    let fresh = links.get(owner, link.id).await?;
    assert_eq!(fresh.delivery_health, DeliveryHealth::Healthy);
    assert!(fresh.last_delivery_at.is_some());
    assert_eq!(fresh.consecutive_failures, 0);
    Ok(())
}

async fn seed_terminal_suite_jobs(
    jobs: &PostgresJobStore,
    pool: &PgPool,
    link_id: Uuid,
    now: jiff::Timestamp,
) -> Result<(Vec<Uuid>, Vec<Uuid>), Box<dyn Error>> {
    let mut suite_jobs = Vec::new();
    let mut retained = Vec::new();
    for old in [true, false] {
        for (kind, event_type) in [
            (SUITE_EVENTS_DELIVER_JOB_TYPE, "alpha.activity.completed"),
            (SUITE_EVENTS_DELIVER_JOB_TYPE, "suite.connection.tested"),
            (SUITE_LINKS_REVOKE_JOB_TYPE, ""),
        ] {
            for status in ["succeeded", "failed", "cancelled"] {
                let updated = if old {
                    now - SignedDuration::from_hours(24 * 31)
                } else {
                    now - SignedDuration::from_hours(24 * 29)
                };
                let mut pending = NewJob::new(
                    kind,
                    json!({"link_id":link_id,"envelope":{"type":event_type}}),
                    1,
                );
                pending.created_at = updated;
                pending.run_after = updated;
                let job = jobs.enqueue(pending).await?.job;
                sqlx::query(
                    "UPDATE job_outbox SET status=$2,updated_at=$3,failure_reason=$4 WHERE id=$1",
                )
                .bind(job.id)
                .bind(status)
                .bind(updated.to_sqlx())
                .bind((status == "failed").then_some("permanent"))
                .execute(pool)
                .await?;
                suite_jobs.push(job.id);
                if !old {
                    retained.push(job.id);
                }
            }
        }
    }
    Ok((suite_jobs, retained))
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn suite_cleanup_retains_its_history_until_30_days_after_generic_cleanup() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let (link, _) = exchange_link(
        &SuiteLinkService::new(Arc::clone(&context)),
        owner,
        None,
        None,
    )
    .await?;
    let now = Timestamp::now();
    context
        .store
        .record_delivery(link.user_id, link.id, DeliveryAction::Delivered, now)
        .await?;
    let jobs = PostgresJobStore::new(db.pool.clone()).retain_kinds(&baukit_suite::SUITE_JOB_TYPES);
    let (mut suite_jobs, mut retained) =
        seed_terminal_suite_jobs(&jobs, &db.pool, link.id, now).await?;
    let ordinary_updated = now - SignedDuration::from_hours(24 * 31);
    let mut pending = NewJob::new("email.send", json!({}), 1);
    pending.created_at = ordinary_updated;
    pending.run_after = ordinary_updated;
    let ordinary = jobs.enqueue(pending).await?.job;
    sqlx::query("UPDATE job_outbox SET status='succeeded',updated_at=$2 WHERE id=$1")
        .bind(ordinary.id)
        .bind(ordinary_updated.to_sqlx())
        .execute(&db.pool)
        .await?;
    let generic_cutoff = now - SignedDuration::from_hours(24 * 7);
    assert_eq!(
        jobs.cleanup_terminal_jobs(
            TerminalJobCutoffs {
                succeeded_before: generic_cutoff,
                cancelled_before: generic_cutoff,
                failed_before: generic_cutoff,
            },
            100,
        )
        .await?,
        TerminalJobCleanupOutcome {
            succeeded: 1,
            cancelled: 0,
            failed: 0,
        }
    );
    let mut after_generic: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM job_outbox")
        .fetch_all(&db.pool)
        .await?;
    after_generic.sort();
    suite_jobs.sort();
    assert_eq!(after_generic, suite_jobs);
    let result = context.store.cleanup(now).await?;
    assert_eq!(result.terminal_jobs, 9);
    let mut remaining: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM job_outbox")
        .fetch_all(&db.pool)
        .await?;
    remaining.sort();
    retained.sort();
    assert_eq!(remaining, retained);
    assert!(context.store.find_link(link.id).await?.is_some());
    Ok(())
}

async fn assert_corrupt_request_state_fails_completion(
    links: &SuiteLinkService,
    corrupt: &Router,
    owner: Uuid,
    pool: &PgPool,
) -> TestResult {
    let started = links
        .start(
            SuiteUser {
                id: owner,
                suite_subject: None,
                display_name: None,
            },
            LinkStartRequest {
                peer_app: "beta".to_owned(),
                state_nonce: "nonce".to_owned(),
                return_url: "http://127.0.0.1:12340/suite/linked".to_owned(),
            },
            Timestamp::now(),
        )
        .in_system_scope()
        .await?;
    sqlx::query("UPDATE suite_link_requests SET state_hash='\\x01'::bytea WHERE id=$1")
        .bind(started.request_id)
        .execute(pool)
        .await?;
    let token = common::TestTokenIssuer::new().user_token(owner)?;
    let (status, body) = call(
        corrupt,
        "POST",
        &format!("/suite/links/requests/{}/complete", started.request_id),
        Some(&token),
        json!({"code":"unused-code"}),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["error"]["code"], "internal_server_error");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn unavailable_appliers_and_corrupt_storage_fail_with_retryable_or_internal_errors()
-> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let links = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&links, owner, None, None).await?;
    let mut event: EventEnvelope = activity(24, Some(24)).envelope("remote", "beta");
    event.event_type = "beta.activity.completed".into();
    event.user_id = "remote".to_owned();
    event.occurred_at = Timestamp::now();
    let raw = serde_json::to_vec(&event)?;
    let link_secret = secret(&db.pool, &link).await;
    let request = || {
        Request::builder()
            .method("POST")
            .uri(format!("/api/v1/suite/inbound/{}", link.id))
            .header("content-type", "application/json; charset=utf-8")
            .header("x-suite-source", "beta")
            .header("x-suite-delivery-id", &event.event_id)
            .header(
                "x-suite-timestamp",
                event.occurred_at.as_second().to_string(),
            )
            .header(
                "x-suite-signature",
                sign_webhook_hmac_sha256(
                    &link_secret,
                    event.occurred_at.as_second(),
                    &event.event_id,
                    &raw,
                ),
            )
            .body(Body::from(raw.clone()))
            .expect("valid test value")
    };
    let unavailable = common::app_with_suite(
        &db.pool,
        Arc::new(SuiteModule {
            links: SuiteLinkService::new(Arc::clone(&context)),
            delivery: SuiteDeliveryService::new(Arc::clone(&context)),
            ingest: SuiteIngestService::<NoSuiteApplier>::with_optional_applier(
                Arc::clone(&context),
                None,
            ),
        }),
    );
    let response = unavailable.oneshot(request()).await?;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()["retry-after"], "300");
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), SUITE_MAX_BODY_BYTES).await?,
    )?;
    assert_eq!(body["error"]["code"], "suite_unavailable");
    let corrupt = common::app_with_suite(
        &db.pool,
        module(
            &db.pool,
            Arc::clone(&context),
            Arc::new(Applier {
                invalid: true,
                ..Applier::default()
            }),
        ),
    );
    let response = corrupt.clone().oneshot(request()).await?;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), SUITE_MAX_BODY_BYTES).await?,
    )?;
    assert_eq!(body["error"]["code"], "internal_server_error");
    let inbox: i64 =
        sqlx::query_scalar("SELECT count(*) FROM suite_inbound_events WHERE link_id=$1")
            .bind(link.id)
            .fetch_one(&db.pool)
            .await?;
    assert_eq!(inbox, 0);
    let writes: i64 = sqlx::query_scalar("SELECT count(*) FROM applied_events")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(writes, 0);
    assert_corrupt_request_state_fails_completion(&links, &corrupt, owner, &db.pool).await?;
    Ok(())
}

async fn assert_link_operations_rejected(
    app: &Router,
    token: &str,
    link_id: Uuid,
    expected: StatusCode,
    code: &str,
) -> TestResult {
    for operation in ["test", "replay"] {
        let body = if operation == "replay" {
            json!({"since":Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::UTC).date().to_string()})
        } else {
            json!({})
        };
        let (status, body) = call(
            app,
            "POST",
            &format!("/suite/links/{link_id}/{operation}"),
            Some(token),
            body,
        )
        .await?;
        assert_eq!(status, expected);
        assert_eq!(body["error"]["code"], code);
    }
    Ok(())
}

async fn run_worker_until_delivery_fails(pool: &PgPool, context: &Arc<SuiteContext>) -> TestResult {
    use baukit_jobs::{WorkerConfig, WorkerRunner};
    use baukit_suite::adapters::jobs::SuiteJobHandler;
    let shutdown = baukit_runtime::ShutdownToken::new(std::time::Duration::from_secs(5));
    let runner = WorkerRunner::new(
        Arc::new(PostgresJobStore::new(pool.clone())),
        Arc::new(SuiteJobHandler::new(Arc::new(SuiteDeliveryService::new(
            Arc::clone(context),
        )))),
        WorkerConfig {
            queue: "suite-events",
            poll_interval: std::time::Duration::from_millis(10),
            ..WorkerConfig::default()
        },
    )?;
    let task = tokio::spawn(runner.run(shutdown.clone()));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let status: String = sqlx::query_scalar(
                "SELECT status FROM job_outbox WHERE job_type='suite.events.deliver'",
            )
            .fetch_one(pool)
            .await?;
            if status == "failed" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Ok::<(), sqlx::Error>(())
    })
    .await??;
    shutdown.trigger();
    task.await??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn disabled_jobs_fail_permanently_and_revoked_failures_leave_link_health_unchanged()
-> TestResult {
    let db = common::postgres_database().await?;
    let receiver = ScriptedWebhookReceiver::start().await?;
    let port = Url::parse(&receiver.url("/"))?
        .port()
        .expect("valid test value");
    let context = make_context(&db.pool, registry("alpha", "beta", 12340, port));
    let owner = user(&db.pool, "suite-disabled-worker").await?;
    let links = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&links, owner, None, None).await?;
    SuiteDeliveryService::new(Arc::clone(&context))
        .test(owner, link.id, Timestamp::now())
        .in_system_scope()
        .await?;
    sqlx::query(
        "UPDATE suite_links SET delivery_health='disabled',consecutive_failures=20,last_failure_code='suite_unauthorized' WHERE id=$1",
    )
    .bind(link.id)
    .execute(&db.pool)
    .await?;
    let token = common::TestTokenIssuer::new().user_token(owner)?;
    let app = common::app_with_suite(
        &db.pool,
        module(&db.pool, Arc::clone(&context), Arc::new(Applier::default())),
    );
    assert_link_operations_rejected(
        &app,
        &token,
        link.id,
        StatusCode::CONFLICT,
        "suite_link_inactive",
    )
    .await?;
    run_worker_until_delivery_fails(&db.pool, &context).await?;
    let history = context.store.deliveries(owner, link.id, 20).await?;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].status, "failed");
    assert_eq!(
        history[0].last_error_code.as_deref(),
        Some("suite_link_disabled")
    );
    assert_eq!(
        links
            .get(owner, link.id)
            .await?
            .last_failure_code
            .as_deref(),
        Some("suite_unauthorized")
    );
    assert_eq!(receiver.calls(), 0);
    links
        .disconnect(owner, link.id, Timestamp::now())
        .in_system_scope()
        .await?;
    let before = links.get(owner, link.id).await?;
    let jobs = PostgresJobStore::new(db.pool.clone());
    for id in [link.id.to_string(), "malformed-uuid".to_owned()] {
        let job = jobs
            .enqueue(NewJob::new(
                SUITE_EVENTS_DELIVER_JOB_TYPE,
                json!({"link_id":id}),
                1,
            ))
            .await?
            .job;
        sqlx::query("UPDATE job_outbox SET status='failed',last_error='suite_link_revoked',failure_reason='permanent',updated_at=now() WHERE id=$1").bind(job.id).execute(&db.pool).await?;
    }
    let after = links.get(owner, link.id).await?;
    assert_eq!(after.consecutive_failures, before.consecutive_failures);
    assert_eq!(after.last_failure_code, before.last_failure_code);
    assert_eq!(after.delivery_health, before.delivery_health);
    assert_link_operations_rejected(
        &app,
        &token,
        link.id,
        StatusCode::GONE,
        "suite_link_revoked",
    )
    .await?;
    Ok(())
}
const PEERS: &str = include_str!("../../../../fixtures/suite-events/v1/peers.json");
const CATALOG: &str = include_str!("../../../../fixtures/suite-events/v1/catalog.json");
struct Identities(PgPool);
impl SuiteIdentitySource for Identities {
    async fn identity(&self, owner: Uuid) -> Result<SuiteIdentity, SuiteStoreError> {
        let name: String = sqlx::query_scalar("SELECT display_name FROM users WHERE id=$1")
            .bind(owner)
            .fetch_one(&self.0)
            .await
            .map_err(|error| SuiteStoreError::Storage(error.to_string()))?;
        Ok(SuiteIdentity {
            subject: owner.to_string(),
            display_name: Some(name),
        })
    }
    async fn identity_in_transaction(
        &self,
        connection: &mut sqlx::PgConnection,
        owner: Uuid,
    ) -> Result<SuiteIdentity, SuiteStoreError> {
        let name: String = sqlx::query_scalar("SELECT display_name FROM users WHERE id=$1")
            .bind(owner)
            .fetch_one(connection)
            .await
            .map_err(|error| SuiteStoreError::Storage(error.to_string()))?;
        Ok(SuiteIdentity {
            subject: owner.to_string(),
            display_name: Some(name),
        })
    }
}
#[derive(Default)]
struct History {
    reads: std::sync::atomic::AtomicUsize,
    ending: lent_transaction::Ending,
}
impl SuiteReplaySource for History {
    async fn replay_since(
        &self,
        connection: &mut sqlx::PgConnection,
        owner: Uuid,
        since: jiff::civil::Date,
    ) -> Result<Vec<SuiteEvent>, SuiteStoreError> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let events: Vec<(String, String, jiff_sqlx::Timestamp, Value)> = sqlx::query_as("SELECT event_type,natural_key,occurred_at,payload FROM history_events WHERE owner_id=$1 AND occurred_at::date >= $2 ORDER BY occurred_at,natural_key")
            .bind(owner).bind(since.to_sqlx()).fetch_all(&mut *connection).await.map_err(|error| SuiteStoreError::Storage(error.to_string()))?;
        self.ending.stop(connection).await?;
        events
            .into_iter()
            .map(|(event_type, natural_key, occurred_at, payload)| {
                Ok(SuiteEvent {
                    event_type,
                    natural_key,
                    occurred_at: occurred_at.to_jiff(),
                    payload: serde_json::from_value(payload)
                        .map_err(|error| SuiteStoreError::InvalidData(error.to_string()))?,
                })
            })
            .collect()
    }
}
fn make_context(pool: &PgPool, registry: Arc<PeerRegistry>) -> Arc<SuiteContext> {
    make_context_with(
        pool,
        registry,
        TestPeer::Http(Box::new(ReqwestSuitePeerClient::new(true).expect("client"))),
    )
}
fn make_context_with(
    pool: &PgPool,
    registry: Arc<PeerRegistry>,
    peer: TestPeer,
) -> Arc<SuiteContext> {
    let seed = NEXT_SECRET_SEED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    make_seeded_context(pool, registry, peer, SeededSecretRng::with_seed(seed))
}
fn make_seeded_context(
    pool: &PgPool,
    registry: Arc<PeerRegistry>,
    peer: TestPeer,
    secret_rng: SeededSecretRng,
) -> Arc<SuiteContext> {
    let catalog = Arc::new(PayloadCatalog::from_json(CATALOG).expect("catalog"));
    let identities = Arc::new(Identities(pool.clone()));
    Arc::new(SuiteContext::new(
        Arc::clone(&registry),
        Arc::clone(&catalog),
        SuiteDependencies {
            store: Arc::new(PostgresSuiteLinkStore::new(pool.clone())),
            outbox: Arc::new(PostgresSuiteEventOutbox::new(
                pool.clone(),
                registry,
                catalog,
                Arc::<Identities>::clone(&identities),
                true,
            )),
            peer: Arc::new(peer),
            limiter: TestLimiter::Memory(Arc::new(InMemoryRateLimitStore::default())),
            replay: Arc::new(History::default()),
            identities,
            clock: baukit_core::clock::SystemClock,
            secret_rng,
        },
        SuiteServiceConfig {
            keys: Some(ring::postgres_keys(pool).expect("ring keys")),
            initial_replay_days: 90,
            share_xp: true,
        },
    ))
}
fn make_outbox(
    pool: PgPool,
    context: &Arc<SuiteContext>,
    share_xp: bool,
) -> PostgresSuiteEventOutbox<Identities> {
    PostgresSuiteEventOutbox::new(
        pool,
        Arc::clone(&context.registry),
        Arc::clone(&context.catalog),
        Arc::clone(&context.identities),
        share_xp,
    )
}
fn module<A: SuiteEventApplier>(
    _pool: &PgPool,
    context: Arc<SuiteContext>,
    applier: Arc<A>,
) -> Arc<SuiteModule<A>> {
    Arc::new(SuiteModule {
        links: SuiteLinkService::new(Arc::clone(&context)),
        delivery: SuiteDeliveryService::new(Arc::clone(&context)),
        ingest: SuiteIngestService::new(context, applier),
    })
}
fn activity(minutes: u32, xp: Option<u32>) -> SuiteEvent {
    let id = Uuid::now_v7();
    let mut payload = json!({"activityId": id, "minutes": minutes})
        .as_object()
        .expect("map")
        .clone();
    if let Some(xp) = xp {
        payload.insert("xp".into(), json!(xp));
    }
    SuiteEvent {
        event_type: "alpha.activity.completed".into(),
        natural_key: id.to_string(),
        occurred_at: Timestamp::from_microsecond(Timestamp::now().as_microsecond())
            .expect("valid test value"),
        payload,
    }
}
mod common {
    use super::*;
    pub struct TestDatabase {
        pub pool: PgPool,
        pub _container: baukit_test::PostgresTestContainer,
    }
    pub async fn postgres_database() -> Result<TestDatabase, Box<dyn Error>> {
        let database = postgres_database_before_probes().await?;
        for migration in [
            SUITE_DELIVERY_PROBES_MIGRATION_SQL,
            SUITE_VALIDATE_LINK_CHECKS_MIGRATION_SQL,
        ] {
            sqlx::raw_sql(migration).execute(&database.pool).await?;
        }
        ring::migrate(&database.pool).await?;
        Ok(database)
    }
    pub async fn postgres_database_before_probes() -> Result<TestDatabase, Box<dyn Error>> {
        let database = postgres_database_before_lock_order().await?;
        sqlx::raw_sql(SUITE_LOCK_ORDER_MIGRATION_SQL)
            .execute(&database.pool)
            .await?;
        sqlx::raw_sql(SUITE_RECORD_IDS_MIGRATION_SQL)
            .execute(&database.pool)
            .await?;
        Ok(database)
    }
    pub async fn postgres_database_before_lock_order() -> Result<TestDatabase, Box<dyn Error>> {
        let container = baukit_test::start_postgres().await?;
        let pool = PgPool::connect(container.connection_url()).await?;
        for migration in [
            baukit_jobs::POSTGRES_MIGRATION_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0002_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0003_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0004_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0005_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0006_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0007_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0008_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0009_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0010_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0011_SQL,
            SUITE_MIGRATION_SQL,
            SUITE_RUNTIME_MIGRATION_SQL,
        ] {
            sqlx::raw_sql(migration).execute(&pool).await?;
        }
        sqlx::raw_sql("CREATE TABLE users (id uuid PRIMARY KEY, email text NOT NULL, username text NOT NULL, display_name text NOT NULL); CREATE TABLE applied_events (owner_id uuid NOT NULL, event_id text NOT NULL, replay boolean NOT NULL, reward_mode text NOT NULL, payload jsonb NOT NULL, PRIMARY KEY(owner_id,event_id)); CREATE TABLE history_events(owner_id uuid NOT NULL,event_type text NOT NULL,natural_key text NOT NULL,occurred_at timestamptz NOT NULL,payload jsonb NOT NULL);").execute(&pool).await?;
        Ok(TestDatabase {
            pool,
            _container: container,
        })
    }
    pub struct TestTokenIssuer;
    impl TestTokenIssuer {
        pub fn new() -> Self {
            Self
        }
        pub fn user_token(&self, owner: Uuid) -> Result<String, Box<dyn Error>> {
            Ok(owner.to_string())
        }
    }
    async fn principal(
        mut request: Request<Body>,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        if let Some(owner) = request
            .headers()
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .and_then(|value| Uuid::parse_str(value).ok())
        {
            request.extensions_mut().insert(SuiteUser {
                id: owner,
                suite_subject: None,
                display_name: None,
            });
            return system_scope(request, next).await;
        }
        next.run(request).await
    }
    const TEST_PUBLIC_REQUESTS_PER_MINUTE: u64 = 10_000;

    pub fn limited<A: SuiteApi>(state: baukit_suite::adapters::http::SuiteHttpState<A>) -> Router {
        baukit_suite::adapters::public_limit::limited_router(
            state,
            Arc::new(InMemoryRateLimitStore::default()),
            baukit_suite::adapters::public_limit::SuitePublicRateLimit::new()
                .and_then(|limit| {
                    Ok(limit.with_quota(baukit_ratelimit::Quota::new(
                        TEST_PUBLIC_REQUESTS_PER_MINUTE,
                        std::time::Duration::from_secs(60),
                        TEST_PUBLIC_REQUESTS_PER_MINUTE,
                    )?))
                })
                .expect("test suite public quota is valid"),
        )
        .layer(axum::middleware::from_fn(with_peer))
    }

    async fn with_peer(
        mut request: axum::extract::Request,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                [192, 0, 2, 1],
                4000,
            ))));
        next.run(request).await
    }
    pub fn app_with_suite<A: SuiteApi>(_pool: &PgPool, api: Arc<A>) -> Router {
        Router::new()
            .nest(
                "/api/v1",
                limited(baukit_suite::adapters::http::SuiteHttpState { api }),
            )
            .layer(axum::middleware::from_fn(principal))
    }
}

#[derive(Default)]
struct FixedWindowLimiter {
    calls: Mutex<Vec<(String, u64, std::time::Duration)>>,
    counts: Mutex<BTreeMap<String, u64>>,
}
impl baukit_ratelimit::RateLimitStore for FixedWindowLimiter {
    async fn check_and_consume(
        &self,
        key: &str,
        quota: baukit_ratelimit::Quota,
    ) -> Result<baukit_ratelimit::RateLimitDecision, baukit_ratelimit::RateLimitStoreError> {
        self.calls
            .lock()
            .expect("calls")
            .push((key.into(), quota.capacity(), quota.period()));
        let mut counts = self.counts.lock().expect("limiter");
        let count = counts.entry(key.into()).or_default();
        let allowed = *count < quota.capacity();
        if allowed {
            *count += 1;
        }
        Ok(baukit_ratelimit::RateLimitDecision {
            allowed,
            remaining: quota.capacity().saturating_sub(*count),
            retry_after: if allowed {
                std::time::Duration::ZERO
            } else {
                quota.period()
            },
        })
    }
}

async fn signed_route(
    app: &Router,
    id: Uuid,
    event: &EventEnvelope,
    key: &[u8],
    replay: bool,
) -> Result<(StatusCode, Value, axum::http::HeaderMap), Box<dyn Error>> {
    let raw = serde_json::to_vec(event)?;
    let timestamp = Timestamp::now().as_second();
    let mut request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/suite/inbound/{id}"))
        .header("content-type", "application/json")
        .header("x-suite-source", &event.source_app)
        .header("x-suite-delivery-id", &event.event_id)
        .header("x-suite-timestamp", timestamp.to_string())
        .header(
            "x-suite-signature",
            sign_webhook_hmac_sha256(key, timestamp, &event.event_id, &raw),
        )
        .header(
            SUITE_SIGNATURE_V2_HEADER,
            sign_suite_v2(key, timestamp, &event.event_id, replay, &raw),
        );
    if replay {
        request = request.header("x-suite-replay", "1");
    }
    let response = app.clone().oneshot(request.body(Body::from(raw))?).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), SUITE_MAX_BODY_BYTES).await?;
    Ok((status, serde_json::from_slice(&body)?, headers))
}
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn receiving_deduplicates_conflicts_isolates_owners_and_makes_replay_rewardless() -> TestResult
{
    let (db, context, owner) = authorizer_fixture().await?;
    let links = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&links, owner, None, None).await?;
    let other = user(&db.pool, "other-owner").await?;
    let (other_link, _) = exchange_link(&links, other, None, None).await?;
    let applier = Arc::new(Applier::default());
    let app = common::app_with_suite(
        &db.pool,
        module(
            &db.pool,
            Arc::clone(&context),
            Arc::<Applier>::clone(&applier),
        ),
    );
    let mut event = activity(24, Some(24)).envelope("remote", "beta");
    event.event_type = "beta.activity.completed".into();
    let key = secret(&db.pool, &link).await;
    for (status, outcome) in [
        (StatusCode::ACCEPTED, "granted"),
        (StatusCode::OK, "duplicate"),
    ] {
        let response = signed_route(&app, link.id, &event, &key, false).await?;
        assert_eq!(response.0, status);
        assert_eq!(response.1["outcome"], outcome);
    }
    assert_eq!(applier.calls.lock().expect("calls").len(), 1);
    let wrong_key = signed_route(&app, other_link.id, &event, &key, false).await?;
    assert_eq!(wrong_key.0, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong_key.1["error"]["code"], "suite_signature_invalid");
    let mut moved = event.clone();
    moved.occurred_at -= SignedDuration::from_secs(60);
    let moved = signed_route(&app, link.id, &moved, &key, false).await?;
    assert_eq!(moved.1["error"]["code"], "suite_event_id_conflict");
    event.payload.insert("minutes".into(), json!(25));
    let conflict = signed_route(&app, link.id, &event, &key, false).await?;
    assert_eq!(conflict.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(conflict.1["error"]["code"], "suite_event_id_conflict");
    let other_response = signed_route(
        &app,
        other_link.id,
        &event,
        &secret(&db.pool, &other_link).await,
        false,
    )
    .await?;
    assert_eq!(other_response.0, StatusCode::ACCEPTED);
    event.event_id = Uuid::new_v5(&SUITE_EVENT_NAMESPACE, b"replayed").to_string();
    event.occurred_at = Timestamp::now() - SignedDuration::from_hours(24 * 200);
    let stale = signed_route(&app, link.id, &event, &key, false).await?;
    assert_eq!(stale.1["error"]["code"], "event_too_old");
    let replay = signed_route(&app, link.id, &event, &key, true).await?;
    assert_eq!(replay.0, StatusCode::ACCEPTED);
    assert_eq!(replay.1["outcome"], "no_rule");
    assert_eq!(replay.1["ledgerEntryId"], Value::Null);
    let calls = applier.calls.lock().expect("calls").clone();
    assert_eq!(
        calls,
        vec![
            (owner, RewardMode::Native, false),
            (other, RewardMode::Native, false),
            (owner, RewardMode::Off, true)
        ]
    );
    let rows: Vec<(Uuid, bool, String)> = sqlx::query_as(
        "SELECT owner_id,replay,reward_mode FROM applied_events ORDER BY owner_id,replay",
    )
    .fetch_all(&db.pool)
    .await?;
    assert_eq!(rows.len(), 3);
    assert!(rows.contains(&(owner, true, "off".into())));
    event.occurred_at = Timestamp::now();
    event.user_id = "wrong-subject".into();
    assert_eq!(
        signed_route(&app, link.id, &event, &key, false).await?.1["error"]["code"],
        "event_user_mismatch"
    );
    assert_eq!(applier.calls.lock().expect("calls").len(), 3);
    Ok(())
}
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn initial_replay_reads_product_history_and_standalone_rejects_writes() -> TestResult {
    let mut db = common::postgres_database().await?;
    db.pool.close().await;
    db.pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(1))
        .connect(db._container.connection_url())
        .await?;
    let owner = user(&db.pool, "history-owner").await?;
    let event = activity(40, Some(8));
    sqlx::query("INSERT INTO history_events(owner_id,event_type,natural_key,occurred_at,payload) VALUES($1,$2,$3,$4,$5)")
        .bind(owner).bind(&event.event_type).bind(&event.natural_key).bind(event.occurred_at.to_sqlx()).bind(json!(event.payload)).execute(&db.pool).await?;
    let context = make_context(&db.pool, registry("alpha", "beta", 12340, 12341));
    let links = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&links, owner, None, None).await?;
    let jobs: Vec<Value> =
        sqlx::query_scalar("SELECT payload FROM job_outbox WHERE job_type='suite.events.deliver'")
            .fetch_all(&db.pool)
            .await?;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["replay"], true);
    assert_eq!(
        jobs[0]["envelope"],
        json!(event.envelope(&owner.to_string(), "alpha"))
    );
    assert_eq!(jobs[0]["link_id"], link.id.to_string());
    let mut transaction = db.pool.begin().await?;
    assert_eq!(
        context
            .outbox
            .enqueue_in_transaction(&mut transaction, owner, &[activity(5, None)])
            .await?,
        1
    );
    transaction.rollback().await?;
    let standalone = Arc::new(PeerRegistry::new(
        "alpha",
        PEERS,
        PeerRegistrySettings::default(),
    )?);
    let context = make_context(&db.pool, standalone);
    let app = common::app_with_suite(
        &db.pool,
        module(&db.pool, context, Arc::new(Applier::default())),
    );
    let token = owner.to_string();
    assert_eq!(
        call(&app, "GET", "/suite/peers", Some(&token), Value::Null).await?,
        (StatusCode::OK, json!([]))
    );
    let response = call(
        &app,
        "POST",
        "/suite/links",
        Some(&token),
        json!({"peerApp":"beta","returnUrl":"alpha://suite/linked","stateNonce":"n"}),
    )
    .await?;
    assert_eq!(response.0, StatusCode::FORBIDDEN);
    assert_eq!(response.1["error"]["code"], "suite_disabled");
    Ok(())
}

impl SuiteErasureOwnerLookup for Identities {
    async fn owner(&self, subject: &str) -> Result<Option<Uuid>, sqlx::Error> {
        let Ok(owner) = Uuid::parse_str(subject) else {
            return Ok(None);
        };
        sqlx::query_scalar("SELECT id FROM users WHERE id=$1")
            .bind(owner)
            .fetch_optional(&self.0)
            .await
    }
    async fn owner_in_transaction(
        &self,
        connection: &mut sqlx::PgConnection,
        subject: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        let Ok(owner) = Uuid::parse_str(subject) else {
            return Ok(None);
        };
        sqlx::query_scalar("SELECT id FROM users WHERE id=$1")
            .bind(owner)
            .fetch_optional(connection)
            .await
    }
    async fn lock_owner_in_transaction(
        &self,
        connection: &mut sqlx::PgConnection,
        owner: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM users WHERE id=$1 FOR UPDATE")
            .bind(owner)
            .fetch_optional(connection)
            .await
            .map(|_| ())
    }
}
struct ProductDeletion {
    peer: Arc<ScriptedWebhookReceiver>,
    expected_calls: usize,
}
impl baukit_erasure::ProductErasure for ProductDeletion {
    async fn erase(
        &self,
        work: &mut baukit_erasure::PgUnitOfWork,
        subject: &str,
    ) -> Result<(), sqlx::Error> {
        let connection = work.connection();
        assert_eq!(self.peer.calls(), self.expected_calls);
        let owner =
            Uuid::parse_str(subject).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        let suite_rows: i64 =
            sqlx::query_scalar("SELECT count(*) FROM suite_links WHERE user_id=$1")
                .bind(owner)
                .fetch_one(&mut *connection)
                .await?;
        assert_eq!(suite_rows, 0);
        sqlx::query("DELETE FROM users WHERE id=$1")
            .bind(owner)
            .execute(connection)
            .await?;
        Ok(())
    }
}
struct IdentityDeletion;
impl baukit_erasure::IdentityAccountDeleter for IdentityDeletion {
    async fn delete_account(&self, _: &str) -> Result<(), baukit_erasure::IdentityDeletionError> {
        Ok(())
    }
}
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn erasure_revokes_every_health_state_first_and_removes_every_suite_row() -> TestResult {
    check_suite_erasure(baukit_erasure::IdentityRetention::Delete {
        deleter: Arc::new(IdentityDeletion),
        provider_id: "test".into(),
        inline_timeout: std::time::Duration::from_millis(500),
        max_attempts: 10,
    })
    .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn erasure_retains_shared_identity_and_completes_after_suite_cleanup() -> TestResult {
    check_suite_erasure(baukit_erasure::IdentityRetention::Retain).await
}

async fn seed_owner_suite_rows(
    pool: &PgPool,
    context: &Arc<SuiteContext>,
    links: &SuiteLinkService,
    owner: Uuid,
    link: &SuiteLink,
) -> TestResult {
    let event = activity(10, Some(2));
    let mut connection = pool.begin().await?;
    context
        .outbox
        .enqueue_in_transaction(&mut connection, owner, &[event])
        .await?;
    context
        .outbox
        .enqueue_revoke_in_transaction(&mut connection, link.id)
        .await?;
    connection.commit().await?;
    let mut inbound = activity(10, Some(2)).envelope("remote", "beta");
    inbound.event_type = "beta.activity.completed".into();
    let app = common::app_with_suite(
        pool,
        module(pool, Arc::clone(context), Arc::new(Applier::default())),
    );
    assert_eq!(
        signed_route(&app, link.id, &inbound, &secret(pool, link).await, false)
            .await?
            .0,
        StatusCode::ACCEPTED
    );
    links
        .start(
            SuiteUser {
                id: owner,
                ..SuiteUser::default()
            },
            LinkStartRequest {
                peer_app: "beta".into(),
                return_url: "http://127.0.0.1:12340/suite/linked".into(),
                state_nonce: "nonce".into(),
            },
            Timestamp::now(),
        )
        .in_system_scope()
        .await?;
    Ok(())
}

async fn assert_owner_suite_rows_erased(pool: &PgPool, owner: Uuid) -> TestResult {
    let remaining: (i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM users WHERE id=$1), (SELECT count(*) FROM job_outbox WHERE job_type='identity.account.delete')")
            .bind(owner).fetch_one(pool).await?;
    assert_eq!(remaining, (0, 0));
    let rows: (i64,i64,i64,i64,i64) = sqlx::query_as("SELECT (SELECT count(*) FROM suite_links WHERE user_id=$1),(SELECT count(*) FROM suite_link_codes WHERE user_id=$1),(SELECT count(*) FROM suite_link_requests WHERE user_id=$1),(SELECT count(*) FROM suite_inbound_events WHERE user_id=$1),(SELECT count(*) FROM job_outbox WHERE job_type=ANY($2))")
            .bind(owner).bind(SUITE_JOB_TYPES.as_slice()).fetch_one(pool).await?;
    assert_eq!(rows, (0, 0, 0, 0, 0));
    Ok(())
}

async fn assert_last_request_is_signed_revoke(
    pool: &PgPool,
    receiver: &ScriptedWebhookReceiver,
    link: &SuiteLink,
) -> TestResult {
    let request = receiver.received_requests().last().expect("revoke").clone();
    assert!(
        request
            .uri()
            .path()
            .ends_with(&format!("/suite/links/{}/revoke", link.remote_link_id))
    );
    assert_eq!(request.header("x-suite-source"), Some("alpha"));
    assert!(verify_webhook_hmac_sha256(
        [secret(pool, link).await.as_slice()],
        request
            .header("x-suite-timestamp")
            .expect("timestamp")
            .parse()?,
        request.header("x-suite-delivery-id").expect("id"),
        request.body(),
        request.header("x-suite-signature").expect("signature")
    ));
    Ok(())
}

async fn use_single_connection_with_erasure_schema(db: &mut common::TestDatabase) -> TestResult {
    db.pool.close().await;
    db.pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(1))
        .connect(db._container.connection_url())
        .await?;
    for migration in [
        baukit_erasure::POSTGRES_MIGRATION_SQL,
        baukit_erasure::POSTGRES_REONBOARDING_MIGRATION_SQL,
        baukit_credential_vault::managed::DATA_KEYS_MIGRATION_SQL,
        baukit_erasure::POSTGRES_HASH_KEYS_MIGRATION_SQL,
    ] {
        sqlx::raw_sql(migration).execute(&db.pool).await?;
    }
    Ok(())
}

async fn check_suite_erasure(
    identity_retention: baukit_erasure::IdentityRetention<Arc<IdentityDeletion>>,
) -> TestResult {
    use baukit_suite::services::erase_with_suite;
    let mut db = common::postgres_database().await?;
    use_single_connection_with_erasure_schema(&mut db).await?;
    let receiver = Arc::new(ScriptedWebhookReceiver::start().await?);
    let port = Url::parse(&receiver.url("/"))?.port().expect("port");
    let context = make_context(&db.pool, registry("alpha", "beta", 12340, port));
    let links = SuiteLinkService::new(Arc::clone(&context));
    let mut expected_calls = 0;
    for (status, health) in [
        ("active", "healthy"),
        ("needs_attention", "needs_attention"),
        ("active", "disabled"),
        ("revoked", "disabled"),
    ] {
        let owner = user(&db.pool, &format!("erase-{expected_calls}")).await?;
        let (link, _) = exchange_link(&links, owner, None, None).await?;
        seed_owner_suite_rows(&db.pool, &context, &links, owner, &link).await?;
        sqlx::query("UPDATE suite_links SET status=$2,delivery_health=$3 WHERE id=$1")
            .bind(link.id)
            .bind(status)
            .bind(health)
            .execute(&db.pool)
            .await?;
        receiver.push_response(if status == "revoked" {
            ScriptedWebhookResponse::pending()
        } else {
            ScriptedWebhookResponse::new(503)
        });
        expected_calls += 1;
        let adapter = Arc::new(PostgresSuiteErasure::new(
            PostgresSuiteLinkStore::new(db.pool.clone()),
            Arc::new(Identities(db.pool.clone())),
            Arc::new(ProductDeletion {
                peer: Arc::clone(&receiver),
                expected_calls,
            }),
        ));
        let notifier = SuiteErasureNotificationService::new(
            Arc::clone(&adapter),
            Arc::new(SuiteDeliveryService::new(Arc::clone(&context))),
        );
        let service = baukit_erasure::ErasureService::new(
            baukit_erasure::PostgresErasureStore::new(
                db.pool.clone(),
                baukit_erasure::test_support::started_hash_keys(&db.pool).await?,
            ),
            identity_retention.clone(),
        )?;
        let receipt = erase_with_suite(
            &service,
            &notifier,
            &owner.to_string(),
            None,
            &format!("suite-erasure-key-{expected_calls}"),
            adapter.as_ref(),
        )
        .await?;
        assert_eq!(receipt.status, baukit_erasure::ErasureState::Completed);
        assert_eq!(receipt.status_code(), StatusCode::OK);
        assert!(receipt.completed_at.is_some());
        assert_eq!(
            service
                .store()
                .status(&owner.to_string(), receipt.operation_id)
                .await?,
            Some(receipt)
        );
        assert!(service.store().is_fenced(&owner.to_string(), None).await?);
        assert_owner_suite_rows_erased(&db.pool, owner).await?;
        assert_last_request_is_signed_revoke(&db.pool, &receiver, &link).await?;
    }
    Ok(())
}

async fn link_in_process(
    a: &Router,
    b: &Router,
    a_owner: Uuid,
    b_owner: Uuid,
    a_api: &Arc<impl SuiteApi>,
) -> Result<SuiteLink, Box<dyn Error>> {
    let start = call(
        a,
        "POST",
        "/suite/links",
        Some(&a_owner.to_string()),
        json!({"peerApp":"beta","returnUrl":"alpha://suite/linked","stateNonce":"client-nonce"}),
    )
    .await?;
    assert_eq!(start.0, StatusCode::CREATED);
    let url = start.1["authorizeUrl"].as_str().expect("authorization URL");
    let authorization = call(b, "POST", "/suite/authorizations", Some(&b_owner.to_string()), json!({"client":"alpha","state":query(url,"state"),"codeChallenge":query(url,"code_challenge")})).await?;
    assert_eq!(authorization.0, StatusCode::OK);
    let callback = authorization.1["redirectUrl"].as_str().expect("callback");
    let complete = call(
        a,
        "POST",
        &format!(
            "/suite/links/requests/{}/complete",
            start.1["requestId"].as_str().expect("request")
        ),
        Some(&a_owner.to_string()),
        json!({"code":query(callback,"code")}),
    )
    .await?;
    assert_eq!(complete.0, StatusCode::CREATED, "{}", complete.1);
    let link = a_api
        .get(
            a_owner,
            Uuid::parse_str(complete.1["id"].as_str().expect("link"))?,
        )
        .await?
        .link;
    Ok(link)
}

/// F-05: a reclaimed delivery job's stale attempt must not complete it.
async fn assert_stale_delivery_attempt_cannot_complete(
    pool: &PgPool,
    context: &SuiteContext,
    owner: Uuid,
    link_id: Uuid,
) -> TestResult {
    const WORKER: &str = "suite-worker";
    const KIND: &str = "suite.lease.check";
    let jobs = PostgresJobStore::new(pool.clone());
    let job = jobs.enqueue(NewJob::new(KIND, json!({}), 3)).await?.job;
    let start = Timestamp::now();
    let lease_for = std::time::Duration::from_secs(30);
    let first = jobs
        .claim(WORKER, &[KIND], start, lease_for)
        .await?
        .ok_or("first claim")?;
    let later = start + SignedDuration::from_mins(1);
    let second = jobs
        .claim(WORKER, &[KIND], later, lease_for)
        .await?
        .ok_or("reclaim")?;
    let lease = |claim| DeliveryLease {
        job_id: job.id,
        worker_id: WORKER.to_owned(),
        claim,
    };
    assert!(
        context
            .store
            .complete_delivery(owner, link_id, &lease(first.claims), later)
            .await
            .is_err()
    );
    context
        .store
        .complete_delivery(owner, link_id, &lease(second.claims), later)
        .await?;
    Ok(())
}

/// Two in-process apps, `alpha` and `beta`, each mounted as the other's peer, with one link.
struct InProcessPair {
    db: common::TestDatabase,
    a_owner: Uuid,
    b_owner: Uuid,
    a_context: Arc<SuiteContext>,
    a_api: Arc<SuiteModule<Applier>>,
    b_api: Arc<SuiteModule<Applier>>,
    b_applier: Arc<Applier>,
    link: SuiteLink,
}

async fn in_process_pair() -> Result<InProcessPair, Box<dyn Error>> {
    use baukit_test::suite::InProcessSuitePeer;
    let db = common::postgres_database().await?;
    let a_owner = user(&db.pool, "in-process-a").await?;
    let b_owner = user(&db.pool, "in-process-b").await?;
    let to_a = Arc::new(InProcessSuitePeer::new());
    let to_b = Arc::new(InProcessSuitePeer::new());
    let mut a_context = (*make_context(&db.pool, registry("alpha", "beta", 12340, 12341))).clone();
    let mut b_context = (*make_context(&db.pool, registry("beta", "alpha", 12341, 12340))).clone();
    a_context.peer = Arc::new(TestPeer::InProcess(Arc::clone(&to_b)));
    b_context.peer = Arc::new(TestPeer::InProcess(Arc::clone(&to_a)));
    let a_context = Arc::new(a_context);
    let b_context = Arc::new(b_context);
    let b_applier = Arc::new(Applier::default());
    let a_api = module(
        &db.pool,
        Arc::clone(&a_context),
        Arc::new(Applier::default()),
    );
    let b_api = module(
        &db.pool,
        Arc::clone(&b_context),
        Arc::<Applier>::clone(&b_applier),
    );
    to_a.mount(common::limited(
        baukit_suite::adapters::http::SuiteHttpState {
            api: Arc::clone(&a_api),
        },
    ))?;
    to_b.mount(common::limited(
        baukit_suite::adapters::http::SuiteHttpState {
            api: Arc::clone(&b_api),
        },
    ))?;
    let a = common::app_with_suite(&db.pool, Arc::clone(&a_api));
    let b = common::app_with_suite(&db.pool, Arc::clone(&b_api));
    let link = link_in_process(&a, &b, a_owner, b_owner, &a_api).await?;
    Ok(InProcessPair {
        db,
        a_owner,
        b_owner,
        a_context,
        a_api,
        b_api,
        b_applier,
        link,
    })
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn in_process_peer_links_the_second_app_and_delivers_to_its_real_router() -> TestResult {
    use baukit_test::suite::fixture;
    assert_eq!(fixture("peers.json"), Some(PEERS));
    assert!(fixture("missing.json").is_none());
    let InProcessPair {
        db,
        a_owner,
        b_owner,
        a_context,
        a_api,
        b_api,
        b_applier,
        link,
    } = in_process_pair().await?;
    let remote = b_api.get(b_owner, link.remote_link_id).await?.link;
    assert_eq!(
        secret(&db.pool, &link).await,
        secret(&db.pool, &remote).await
    );
    let event = activity(15, Some(4));
    let delivery = SuiteDeliveryService::new(Arc::clone(&a_context));
    assert_eq!(
        delivery
            .deliver(
                SuiteDeliverJobV1::new(
                    link.id,
                    event.envelope(&a_owner.to_string(), "alpha"),
                    false
                ),
                Timestamp::now()
            )
            .await?,
        DeliveryAction::Delivered
    );
    assert_eq!(
        b_applier.calls.lock().expect("calls").as_slice(),
        &[(b_owner, RewardMode::Native, false)]
    );
    assert_stale_delivery_attempt_cannot_complete(&db.pool, &a_context, a_owner, link.id).await?;
    a_api
        .disconnect(a_owner, link.id, Timestamp::now())
        .in_system_scope()
        .await?;
    assert_eq!(
        delivery
            .revoke(SuiteRevokeJobV1::new(link.id), Timestamp::now())
            .await?,
        DeliveryAction::Delivered
    );
    assert_eq!(
        b_api.get(b_owner, remote.id).await?.link.status,
        LinkStatus::Revoked
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn every_delivery_carries_a_traceparent_and_ingest_links_to_it() -> TestResult {
    use baukit_telemetry::{
        OpenTelemetrySpanExt as _, opentelemetry::trace::TraceContextExt as _,
        testing::TraceCapture,
    };
    use tracing::Instrument as _;
    let capture = TraceCapture::install();
    let pair = in_process_pair().await?;
    let delivery = SuiteDeliveryService::new(Arc::clone(&pair.a_context));
    let job = |minutes| {
        SuiteDeliverJobV1::new(
            pair.link.id,
            activity(minutes, None).envelope(&pair.a_owner.to_string(), "alpha"),
            false,
        )
    };

    let span = tracing::info_span!("suite.deliver");
    let delivery_trace = span.context().span().span_context().trace_id();
    let traced = delivery
        .deliver(job(5), Timestamp::now())
        .instrument(span)
        .await?;
    let untraced = delivery.deliver(job(6), Timestamp::now()).await?;
    assert_eq!(traced, DeliveryAction::Delivered);
    assert_eq!(untraced, DeliveryAction::Delivered);

    let ingests: Vec<_> = capture
        .finished_spans()
        .into_iter()
        .filter(|span| span.name == "suite ingest")
        .collect();
    let links: Vec<Vec<_>> = ingests
        .iter()
        .map(|span| {
            span.links
                .iter()
                .map(|link| link.span_context.trace_id())
                .collect()
        })
        .collect();
    let [traced_links, own_links] = links.as_slice() else {
        panic!("expected two ingest spans, got {links:?}");
    };
    assert_eq!(traced_links, &[delivery_trace]);
    let [own_trace] = own_links.as_slice() else {
        panic!("a delivery without a caller span still opens its own trace, got {own_links:?}");
    };
    assert_ne!(*own_trace, delivery_trace);
    assert_eq!(pair.b_applier.calls.lock().expect("calls").len(), 2);
    drop(pair.db);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn unknown_source_is_rejected_without_a_database_read_or_limiter_key() -> TestResult {
    let db = common::postgres_database().await?;
    let limiter = Arc::new(FixedWindowLimiter::default());
    let mut context = (*make_context(&db.pool, registry("alpha", "beta", 12340, 12341))).clone();
    context.limiter = TestLimiter::Fixed(Arc::<FixedWindowLimiter>::clone(&limiter));
    let app = common::app_with_suite(
        &db.pool,
        module(&db.pool, Arc::new(context), Arc::new(Applier::default())),
    );
    db.pool.close().await;
    let response = signed_route(
        &app,
        Uuid::now_v7(),
        &activity(1, None).envelope("user", "unknown"),
        b"key",
        false,
    )
    .await?;
    assert_eq!(response.0, StatusCode::UNAUTHORIZED);
    assert_eq!(response.1["error"]["code"], "suite_signature_invalid");
    assert!(limiter.counts.lock().expect("counts").is_empty());
    Ok(())
}

async fn assert_peer_metadata(app: &Router, token: &str) -> TestResult {
    let peers = call(app, "GET", "/suite/peers", Some(token), Value::Null).await?;
    assert_eq!(peers.1[0]["scheme"], "beta");
    assert_eq!(peers.1[0]["webUrl"], "http://127.0.0.1:12341");
    assert_eq!(peers.1[0]["shareXpAvailable"], false);
    assert_eq!(
        peers.1[0]["rewardModes"],
        json!(["native", "source_xp", "off"])
    );
    assert!(peers.1[0].get("mappableMetrics").is_none());
    Ok(())
}

async fn assert_replay_window_and_rate_limit(
    app: &Router,
    token: &str,
    link_id: Uuid,
    today: jiff::civil::Date,
) -> TestResult {
    let earliest = today - SignedDuration::from_hours(24 * i64::from(SUITE_MAX_REPLAY_DAYS));
    let path = format!("/suite/links/{}/replay", link_id);
    for since in [
        earliest - SignedDuration::from_hours(24),
        today + SignedDuration::from_hours(24),
    ] {
        let response = call(app, "POST", &path, Some(token), json!({"since":since})).await?;
        assert_eq!(response.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(response.1["error"]["code"], "suite_replay_window");
        assert_eq!(
            response.1["error"]["details"],
            json!({"earliest":earliest,"latest":today})
        );
    }
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1{path}"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&json!({"since":today}))?))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry: u64 = response.headers()["retry-after"].to_str()?.parse()?;
    assert!((1..=u64::try_from(SUITE_REPLAY_INTERVAL_SECONDS)?).contains(&retry));
    Ok(())
}

async fn assert_exchange_failure_budget(
    service: &SuiteLinkService,
    request: ExchangeRequest,
    limiter: &FixedWindowLimiter,
    link_id: Uuid,
) -> TestResult {
    for _ in 0..SUITE_EXCHANGE_FAILURE_LIMIT {
        let mut wrong = request.clone();
        wrong.code_verifier = URL_SAFE_NO_PAD.encode([11u8; 32]);
        assert_eq!(
            service
                .exchange(wrong, Timestamp::now())
                .await
                .expect_err("wrong verifier")
                .code(),
            "suite_code_invalid"
        );
    }
    let mut wrong = request.clone();
    wrong.code_verifier = URL_SAFE_NO_PAD.encode([11u8; 32]);
    assert!(matches!(
        service.exchange(wrong, Timestamp::now()).await,
        Err(SuiteServiceError::RateLimited(_))
    ));
    assert_eq!(
        service.exchange(request, Timestamp::now()).await?.link_id,
        link_id
    );
    assert_eq!(
        limiter
            .counts
            .lock()
            .expect("counts")
            .get("suite:exchange:beta"),
        Some(&u64::from(SUITE_EXCHANGE_FAILURE_LIMIT))
    );
    Ok(())
}

async fn assert_unknown_clients_are_rejected(service: &SuiteLinkService) {
    for i in 0..200 {
        let input = ExchangeRequest {
            client: format!("unknown-{i}"),
            code: URL_SAFE_NO_PAD.encode([9u8; 32]),
            code_verifier: URL_SAFE_NO_PAD.encode([9u8; 32]),
            initiator_link_id: Uuid::now_v7(),
            link_secret: URL_SAFE_NO_PAD.encode([9u8; 32]),
            initiator_subject: "remote".into(),
            initiator_suite_subject: None,
            initiator_display_name: None,
        };
        assert_eq!(
            service
                .exchange(input, Timestamp::now())
                .await
                .expect_err("unknown client")
                .code(),
            "suite_peer_unknown"
        );
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn replay_errors_peer_metadata_and_failed_exchange_budgets_match_the_contract() -> TestResult
{
    let (db, mut context, owner) = authorizer_fixture().await?;
    let history = Arc::new(History::default());
    Arc::get_mut(&mut context).expect("unique context").replay = Arc::<History>::clone(&history);
    let limiter = Arc::new(FixedWindowLimiter::default());
    Arc::get_mut(&mut context).expect("unique context").limiter =
        TestLimiter::Fixed(Arc::<FixedWindowLimiter>::clone(&limiter));
    Arc::get_mut(&mut context).expect("unique context").share_xp = false;
    let service = SuiteLinkService::new(Arc::clone(&context));
    let (link, request) = exchange_link(&service, owner, None, None).await?;
    let app = common::app_with_suite(
        &db.pool,
        module(&db.pool, Arc::clone(&context), Arc::new(Applier::default())),
    );
    let token = owner.to_string();
    assert_peer_metadata(&app, &token).await?;
    history.reads.store(0, std::sync::atomic::Ordering::SeqCst);
    let last: jiff_sqlx::Timestamp =
        sqlx::query_scalar("SELECT last_replay_at FROM suite_links WHERE id=$1")
            .bind(link.id)
            .fetch_one(&db.pool)
            .await?;
    let last = last.to_jiff();
    let exact = SuiteDeliveryService::new(Arc::clone(&context))
        .replay(
            owner,
            link.id,
            last.to_zoned_datetime(jiff::tz::TimeZone::UTC).date(),
            last + SignedDuration::from_secs(1),
        )
        .in_system_scope()
        .await
        .expect_err("cooldown");
    assert!(matches!(
        exact,
        SuiteServiceError::Store(SuiteStoreError::ReplayTooSoon(86_399))
    ));
    assert_eq!(history.reads.load(std::sync::atomic::Ordering::SeqCst), 0);
    let today = Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date();
    assert_replay_window_and_rate_limit(&app, &token, link.id, today).await?;
    assert_eq!(history.reads.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_exchange_failure_budget(&service, request, &limiter, link.id).await?;
    service
        .disconnect(owner, link.id, Timestamp::now())
        .in_system_scope()
        .await?;
    let mut removed = (*context).clone();
    removed.registry = Arc::new(PeerRegistry::new(
        "alpha",
        PEERS,
        PeerRegistrySettings::default(),
    )?);
    assert!(matches!(
        SuiteDeliveryService::new(Arc::new(removed))
            .replay(owner, link.id, today, Timestamp::now())
            .in_system_scope()
            .await,
        Err(SuiteServiceError::LinkRevoked)
    ));
    assert_eq!(history.reads.load(std::sync::atomic::Ordering::SeqCst), 0);
    db.pool.close().await;
    assert_unknown_clients_are_rejected(&service).await;
    assert_eq!(limiter.counts.lock().expect("counts").len(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn ingest_authenticates_before_locking_and_rechecks_revocation_after_the_lock() -> TestResult
{
    let (db, context, owner) = authorizer_fixture().await?;
    let (link, _) = exchange_link(
        &SuiteLinkService::new(Arc::clone(&context)),
        owner,
        None,
        None,
    )
    .await?;
    let applier = Arc::new(Applier::default());
    let app = common::app_with_suite(
        &db.pool,
        module(
            &db.pool,
            Arc::clone(&context),
            Arc::<Applier>::clone(&applier),
        ),
    );
    let mut tx = db.pool.begin().await?;
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await?;
    context.store.lock_ingest_user(&mut tx, owner).await?;
    let mut event = activity(5, None).envelope("remote", "beta");
    event.event_type = "beta.activity.completed".into();
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        signed_route(&app, link.id, &event, &[99; 32], false),
    )
    .await??;
    assert_eq!(response.0, StatusCode::UNAUTHORIZED);
    let link_secret = secret(&db.pool, &link).await;
    let link_id = link.id;
    let server = app.clone();
    let request = tokio::spawn(async move {
        signed_route(&server, link_id, &event, &link_secret, false)
            .await
            .map_err(|error| error.to_string())
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid)))",
            )
            .bind(blocker)
            .fetch_one(&db.pool)
            .await?;
            if waiting {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await??;
    sqlx::query("UPDATE suite_links SET status='revoked' WHERE id=$1")
        .bind(link.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let response = request.await?.map_err(std::io::Error::other)?;
    assert_eq!(response.0, StatusCode::GONE);
    assert_eq!(response.1["error"]["code"], "suite_link_revoked");
    assert!(applier.calls.lock().expect("calls").is_empty());
    let events: i64 = sqlx::query_scalar("SELECT count(*) FROM suite_inbound_events")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(events, 0);
    Ok(())
}

async fn assert_missing_headers_and_stale_timestamps_rejected(
    app: &Router,
    link_id: Uuid,
    event: &EventEnvelope,
    key: &[u8],
) -> TestResult {
    let raw = serde_json::to_vec(event)?;
    for missing in [
        "x-suite-source",
        "x-suite-delivery-id",
        "x-suite-timestamp",
        "x-suite-signature",
        "content-type",
    ] {
        let timestamp = Timestamp::now().as_second();
        let stamp = timestamp.to_string();
        let signature = sign_webhook_hmac_sha256(key, timestamp, &event.event_id, &raw);
        let mut request = Request::builder()
            .method("POST")
            .uri(format!("/api/v1/suite/inbound/{}", link_id));
        for (name, value) in [
            ("content-type", "application/json"),
            ("x-suite-source", "beta"),
            ("x-suite-delivery-id", event.event_id.as_str()),
            ("x-suite-timestamp", stamp.as_str()),
            ("x-suite-signature", signature.as_str()),
        ] {
            if name != missing {
                request = request.header(name, value);
            }
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::from(raw.clone()))?)
            .await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{missing}");
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), SUITE_MAX_BODY_BYTES).await?,
        )?;
        assert_eq!(body["error"]["code"], "suite_signature_invalid");
    }
    for delta in [-301, 600] {
        let timestamp = Timestamp::now().as_second() + delta;
        let request = Request::builder()
            .method("POST")
            .uri(format!("/api/v1/suite/inbound/{}", link_id))
            .header("content-type", "application/json")
            .header("x-suite-source", "beta")
            .header("x-suite-delivery-id", &event.event_id)
            .header("x-suite-timestamp", timestamp.to_string())
            .header(
                "x-suite-signature",
                sign_webhook_hmac_sha256(key, timestamp, &event.event_id, &raw),
            )
            .body(Body::from(raw.clone()))?;
        let response = app.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), SUITE_MAX_BODY_BYTES).await?,
        )?;
        assert_eq!(body["error"]["code"], "suite_signature_invalid");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn signed_http_matrix_hides_revocation_and_protocol_tests_skip_the_applier() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let links = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&links, owner, None, None).await?;
    let applier = Arc::new(Applier::default());
    let app = common::app_with_suite(
        &db.pool,
        module(
            &db.pool,
            Arc::clone(&context),
            Arc::<Applier>::clone(&applier),
        ),
    );
    let event =
        SuiteEvent::connection_test(Uuid::now_v7(), Timestamp::now()).envelope("remote", "beta");
    let key = secret(&db.pool, &link).await;
    assert_missing_headers_and_stale_timestamps_rejected(&app, link.id, &event, &key).await?;
    let mut wrong_source = event.clone();
    wrong_source.source_app = "hebkit".into();
    let response = signed_route(&app, link.id, &wrong_source, &key, false).await?;
    assert_eq!(response.0, StatusCode::UNAUTHORIZED);
    assert_eq!(response.1["error"]["code"], "suite_signature_invalid");
    sqlx::query("UPDATE suite_links SET receives='{}',delivery_health='degraded',consecutive_failures=19 WHERE id=$1").bind(link.id).execute(&db.pool).await?;
    assert_eq!(
        signed_route(&app, link.id, &event, &key, false).await?.0,
        StatusCode::ACCEPTED
    );
    let updated = links.get(owner, link.id).await?;
    assert_eq!(updated.delivery_health, DeliveryHealth::Degraded);
    assert_eq!(updated.consecutive_failures, 19);
    assert!(updated.last_received_at.is_some());
    assert!(applier.calls.lock().expect("calls").is_empty());
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM suite_inbound_events")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(count, 0);
    links
        .disconnect(owner, link.id, Timestamp::now())
        .in_system_scope()
        .await?;
    for (key, status, code) in [
        (
            &[99_u8; 32][..],
            StatusCode::UNAUTHORIZED,
            "suite_signature_invalid",
        ),
        (&key[..], StatusCode::GONE, "suite_link_revoked"),
    ] {
        let response = signed_route(&app, link.id, &event, key, false).await?;
        assert_eq!(response.0, status);
        assert_eq!(response.1["error"]["code"], code);
    }
    Ok(())
}

struct ScriptedExchangePeer {
    responses: Mutex<std::collections::VecDeque<Result<ExchangeResponse, SuitePeerError>>>,
    exchanges: Mutex<Vec<ExchangeRequest>>,
    barrier: Mutex<Option<Arc<tokio::sync::Barrier>>>,
    pool: PgPool,
    transport: ReqwestSuitePeerClient,
}
impl SuitePeerClient for ScriptedExchangePeer {
    async fn exchange(
        &self,
        _: &ActivePeer,
        input: &ExchangeRequest,
    ) -> Result<ExchangeResponse, SuitePeerError> {
        let connection = self
            .pool
            .acquire()
            .await
            .expect("complete must release its transaction before the peer call");
        drop(connection);
        self.exchanges
            .lock()
            .expect("exchanges")
            .push(input.clone());
        let barrier = self.barrier.lock().expect("barrier").clone();
        if let Some(barrier) = barrier {
            barrier.wait().await;
        }
        self.responses
            .lock()
            .expect("responses")
            .pop_front()
            .ok_or(SuitePeerError::InvalidResponse)?
    }
    async fn deliver(
        &self,
        peer: &ActivePeer,
        call: SuiteSignedCall<'_>,
    ) -> Result<SuitePeerResponse, SuitePeerError> {
        self.transport.deliver(peer, call).await
    }
    async fn revoke(
        &self,
        peer: &ActivePeer,
        call: SuiteSignedCall<'_>,
    ) -> Result<SuitePeerResponse, SuitePeerError> {
        self.transport.revoke(peer, call).await
    }
}
async fn assert_invalid_peer_responses_leave_requests_pending(
    service: &SuiteLinkService,
    scripted: &ScriptedExchangePeer,
    valid: &ExchangeResponse,
    code: &str,
    pool: &PgPool,
) -> TestResult {
    for invalid in 0..5 {
        let mut response = valid.clone();
        match invalid {
            0 => response.link_id = Uuid::nil(),
            1 => response.display_name = Some("é".repeat(129)),
            2 => response.display_name = Some("remote\nname".into()),
            3 => response
                .authorizer_sends
                .push("unknown.activity.completed".into()),
            _ => response.subject.clear(),
        }
        scripted
            .responses
            .lock()
            .expect("responses")
            .push_back(Ok(response));
        let owner = user(pool, &format!("invalid-owner-{invalid}")).await?;
        let principal = SuiteUser {
            id: owner,
            ..SuiteUser::default()
        };
        let start = start_app_link(service, &principal).await?;
        assert_eq!(
            service
                .complete(
                    principal,
                    start.request_id,
                    code.to_owned(),
                    Timestamp::now()
                )
                .in_system_scope()
                .await
                .expect_err("invalid peer response")
                .code(),
            "suite_peer_unreachable"
        );
        let pending: (Option<jiff_sqlx::Timestamp>, Option<Uuid>) =
            sqlx::query_as("SELECT consumed_at,link_id FROM suite_link_requests WHERE id=$1")
                .bind(start.request_id)
                .fetch_one(pool)
                .await?;
        assert!(pending.0.is_none() && pending.1.is_none());
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM suite_links WHERE user_id=$1")
            .bind(owner)
            .fetch_one(pool)
            .await?;
        assert_eq!(rows, 0);
    }
    Ok(())
}

async fn assert_concurrent_completes_share_one_exchange(
    service: &SuiteLinkService,
    scripted: &ScriptedExchangePeer,
    valid: &ExchangeResponse,
    owner: Uuid,
    code: String,
    pool: &PgPool,
) -> TestResult {
    scripted
        .responses
        .lock()
        .expect("responses")
        .extend([Ok(valid.clone()), Ok(valid.clone())]);
    scripted.exchanges.lock().expect("exchanges").clear();
    *scripted.barrier.lock().expect("barrier") = Some(Arc::new(tokio::sync::Barrier::new(2)));
    let principal = SuiteUser {
        id: owner,
        ..SuiteUser::default()
    };
    let started = start_app_link(service, &principal).await?;
    let (first, second) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::join!(
            service
                .complete(
                    principal.clone(),
                    started.request_id,
                    code.clone(),
                    Timestamp::now()
                )
                .in_system_scope(),
            service
                .complete(
                    principal.clone(),
                    started.request_id,
                    code.clone(),
                    Timestamp::now()
                )
                .in_system_scope(),
        )
    })
    .await
    .expect("both completes reach exchange without holding the transaction");
    let first = first?;
    assert_eq!(first, second?);
    let exchanges = scripted.exchanges.lock().expect("exchanges").clone();
    assert_eq!(exchanges.len(), 2);
    assert_eq!(exchanges[0], exchanges[1]);
    assert_eq!(exchanges[0].initiator_link_id, first.id);
    let active: i64 =
        sqlx::query_scalar("SELECT count(*) FROM suite_links WHERE user_id=$1 AND status='active'")
            .bind(owner)
            .fetch_one(pool)
            .await?;
    assert_eq!(active, 1);
    service
        .disconnect(owner, first.id, Timestamp::now())
        .in_system_scope()
        .await?;
    service
        .disconnect(owner, first.id, Timestamp::now())
        .in_system_scope()
        .await?;
    let revokes: i64 = sqlx::query_scalar("SELECT count(*) FROM job_outbox WHERE payload->>'link_id'=$1 AND job_type='suite.links.revoke'")
        .bind(first.id.to_string()).fetch_one(pool).await?;
    assert_eq!(revokes, 1);
    assert_eq!(
        service
            .complete(principal, started.request_id, code, Timestamp::now())
            .in_system_scope()
            .await
            .expect_err("revoked completed request")
            .code(),
        "not_found"
    );
    Ok(())
}

async fn start_app_link(
    service: &SuiteLinkService,
    principal: &SuiteUser,
) -> Result<LinkStartResponse, Box<dyn Error>> {
    Ok(service
        .start(
            principal.clone(),
            LinkStartRequest {
                peer_app: "beta".into(),
                return_url: "alpha://suite/linked".into(),
                state_nonce: "nonce".into(),
            },
            Timestamp::now(),
        )
        .in_system_scope()
        .await?)
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn completion_retries_identical_sealed_credentials_outside_the_transaction_and_rejects_invalid_responses()
-> TestResult {
    let mut db = common::postgres_database().await?;
    db.pool.close().await;
    db.pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(1))
        .connect(db._container.connection_url())
        .await?;
    let mut context = (*make_context(&db.pool, registry("alpha", "beta", 12340, 12341))).clone();
    let peer = context.registry.active_peer("beta").expect("peer");
    let valid = ExchangeResponse {
        link_id: Uuid::now_v7(),
        subject: "remote".into(),
        suite_subject: None,
        display_name: Some("Remote".into()),
        authorizer_sends: peer.receives.clone(),
        initiator_sends: peer.sends.clone(),
    };
    let scripted = Arc::new(ScriptedExchangePeer {
        pool: db.pool.clone(),
        transport: ReqwestSuitePeerClient::new(true)?,
        responses: Mutex::new(std::collections::VecDeque::from([
            Err(SuitePeerError::Timeout),
            Ok(valid.clone()),
        ])),
        exchanges: Mutex::new(Vec::new()),
        barrier: Mutex::new(None),
    });
    context.peer = Arc::new(TestPeer::Scripted(Arc::clone(&scripted)));
    let service = SuiteLinkService::new(Arc::new(context));
    let owner = user(&db.pool, "timeout-owner").await?;
    let principal = SuiteUser {
        id: owner,
        ..SuiteUser::default()
    };
    let start = start_app_link(&service, &principal).await?;
    let code = URL_SAFE_NO_PAD.encode([9u8; 32]);
    let completed = service
        .complete(
            principal.clone(),
            start.request_id,
            code.clone(),
            Timestamp::now(),
        )
        .in_system_scope()
        .await?;
    assert_eq!(completed.remote_link_id, valid.link_id);
    let exchanges = scripted.exchanges.lock().expect("exchanges").clone();
    assert_eq!(exchanges.len(), 2);
    assert_eq!(exchanges[0], exchanges[1]);
    assert_eq!(exchanges[0].initiator_link_id, completed.id);
    assert_eq!(exchanges[0].initiator_subject, owner.to_string());
    assert_eq!(
        exchanges[0].initiator_display_name.as_deref(),
        Some("timeout-owner")
    );
    assert_eq!(
        service
            .complete(principal, start.request_id, code.clone(), Timestamp::now())
            .in_system_scope()
            .await?,
        completed
    );
    assert_eq!(scripted.exchanges.lock().expect("exchanges").len(), 2);
    let retained: (bool,bool,bool,bool) = sqlx::query_as("SELECT initiator_link_id IS NULL,secret_ciphertext IS NULL,secret_nonce IS NULL,secret_key_version IS NULL FROM suite_link_requests WHERE id=$1").bind(start.request_id).fetch_one(&db.pool).await?;
    assert_eq!(retained, (true, true, true, true));
    Box::pin(assert_invalid_peer_responses_leave_requests_pending(
        &service, &scripted, &valid, &code, &db.pool,
    ))
    .await?;
    let jobs: i64 = sqlx::query_scalar("SELECT count(*) FROM job_outbox")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(jobs, 0);
    Box::pin(assert_concurrent_completes_share_one_exchange(
        &service, &scripted, &valid, owner, code, &db.pool,
    ))
    .await?;
    Ok(())
}

struct ReplayGrantApplier {
    ledger_only: bool,
}
impl SuiteEventApplier for ReplayGrantApplier {
    async fn apply(
        &self,
        connection: &mut sqlx::PgConnection,
        event: SuiteApplyEvent<'_>,
    ) -> Result<AppliedOutcome, SuiteStoreError> {
        assert!(event.replay);
        assert_eq!(event.reward_mode, RewardMode::Off);
        let mut outcome = Applier::default().apply(connection, event).await?;
        if self.ledger_only {
            outcome.ledger_entry_id = Some("invalid-replay-ledger".into());
        } else {
            outcome.outcome = AppliedOutcomeStatus::Granted;
        }
        Ok(outcome)
    }
}
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_replay_grant_or_ledger_entry_rolls_back_the_inbox_and_product_write() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let (link, _) = exchange_link(
        &SuiteLinkService::new(Arc::clone(&context)),
        owner,
        None,
        None,
    )
    .await?;
    let mut event = activity(12, Some(3)).envelope("remote", "beta");
    event.event_type = "beta.activity.completed".into();
    event.occurred_at = Timestamp::now() - SignedDuration::from_hours(24 * 300);
    for ledger_only in [false, true] {
        let app = common::app_with_suite(
            &db.pool,
            module(
                &db.pool,
                Arc::clone(&context),
                Arc::new(ReplayGrantApplier { ledger_only }),
            ),
        );
        let response =
            signed_route(&app, link.id, &event, &secret(&db.pool, &link).await, true).await?;
        assert_eq!(response.0, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.1["error"]["code"], "internal_server_error");
        let rows: (i64,i64) = sqlx::query_as("SELECT (SELECT count(*) FROM suite_inbound_events),(SELECT count(*) FROM applied_events)").fetch_one(&db.pool).await?;
        assert_eq!(rows, (0, 0));
        assert!(
            SuiteLinkService::new(Arc::clone(&context))
                .get(owner, link.id)
                .await?
                .last_received_at
                .is_none()
        );
    }
    Ok(())
}

async fn assert_erasure_removes_pending_request(
    pool: &PgPool,
    context: &Arc<SuiteContext>,
    owner: Uuid,
) -> TestResult {
    let service = SuiteLinkService::new(Arc::clone(context));
    let principal = SuiteUser {
        id: owner,
        ..SuiteUser::default()
    };
    let request = service
        .start(
            principal.clone(),
            LinkStartRequest {
                peer_app: "beta".into(),
                return_url: format!(
                    "{}/suite/linked",
                    context.registry.public_web_url().expect("web URL")
                ),
                state_nonce: URL_SAFE_NO_PAD.encode([1u8; 32]),
            },
            Timestamp::now(),
        )
        .in_system_scope()
        .await?;
    let mut erasure = pool.begin().await?;
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *erasure)
        .await?;
    context.store.lock_ingest_user(&mut erasure, owner).await?;
    let completion = tokio::spawn(async move {
        service
            .complete(
                principal,
                request.request_id,
                URL_SAFE_NO_PAD.encode([2u8; 32]),
                Timestamp::now(),
            )
            .in_system_scope()
            .await
    });
    wait_for_blocked_connection(pool, blocker).await?;
    sqlx::query("SET LOCAL lock_timeout='1s'")
        .execute(&mut *erasure)
        .await?;
    PostgresSuiteLinkStore::new(pool.clone())
        .erase_owner(&mut erasure, owner)
        .await?;
    erasure.commit().await?;
    assert_eq!(
        completion.await?.expect_err("erased request").code(),
        "not_found"
    );
    let requests: i64 = sqlx::query_scalar("SELECT count(*) FROM suite_link_requests")
        .fetch_one(pool)
        .await?;
    assert_eq!(requests, 0);
    Ok(())
}

async fn assert_erasure_invalidates_pending_exchange(
    pool: &PgPool,
    context: &Arc<SuiteContext>,
    owner: Uuid,
) -> TestResult {
    let service = Arc::new(SuiteLinkService::new(Arc::clone(context)));
    let verifier = URL_SAFE_NO_PAD.encode([9u8; 32]);
    let authorized = service
        .authorize(
            SuiteUser {
                id: owner,
                ..SuiteUser::default()
            },
            AuthorizationRequest {
                client: "beta".into(),
                state: verifier.clone(),
                code_challenge: pkce_challenge(&verifier)?,
                hint: None,
                automatic: false,
            },
            Timestamp::now(),
        )
        .in_system_scope()
        .await?;
    let input = ExchangeRequest {
        client: "beta".into(),
        code: query(&authorized.redirect_url, "code"),
        code_verifier: verifier.clone(),
        initiator_link_id: Uuid::now_v7(),
        link_secret: verifier,
        initiator_subject: "remote".into(),
        initiator_suite_subject: None,
        initiator_display_name: None,
    };
    let mut erasure = pool.begin().await?;
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *erasure)
        .await?;
    context.store.lock_ingest_user(&mut erasure, owner).await?;
    let exchange = tokio::spawn(async move { service.exchange(input, Timestamp::now()).await });
    wait_for_blocked_connection(pool, blocker).await?;
    sqlx::query("SET LOCAL lock_timeout='1s'")
        .execute(&mut *erasure)
        .await?;
    PostgresSuiteLinkStore::new(pool.clone())
        .erase_owner(&mut erasure, owner)
        .await?;
    erasure.commit().await?;
    assert_eq!(
        exchange.await?.expect_err("erased code").code(),
        "suite_code_invalid"
    );
    let rows: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM suite_links),(SELECT count(*) FROM suite_link_codes)",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(rows, (0, 0));

    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn exchange_and_complete_lock_the_owner_before_codes_and_requests_during_erasure()
-> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    assert_erasure_invalidates_pending_exchange(&db.pool, &context, owner).await?;

    assert_erasure_removes_pending_request(&db.pool, &context, owner).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn erasure_waits_for_product_writes_before_deleting_their_suite_jobs() -> TestResult {
    use baukit_erasure::ProductErasure;

    let (db, context, owner) = authorizer_fixture().await?;
    let (link, _) = exchange_link(
        &SuiteLinkService::new(Arc::clone(&context)),
        owner,
        None,
        None,
    )
    .await?;
    sqlx::query("CREATE TABLE product_facts(owner_id uuid REFERENCES users(id) ON DELETE CASCADE, sequence integer NOT NULL)")
        .execute(&db.pool).await?;
    let peer = Arc::new(ScriptedWebhookReceiver::start().await?);
    let adapter = PostgresSuiteErasure::new(
        PostgresSuiteLinkStore::new(db.pool.clone()),
        Arc::new(Identities(db.pool.clone())),
        Arc::new(ProductDeletion {
            peer,
            expected_calls: 0,
        }),
    );
    let mut domain = db.pool.begin().await?;
    context
        .outbox
        .lock_owner_in_transaction(&mut domain, owner)
        .await?;
    sqlx::query("INSERT INTO product_facts(owner_id,sequence) VALUES($1,1)")
        .bind(owner)
        .execute(&mut *domain)
        .await?;
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *domain)
        .await?;
    let pool = db.pool.clone();
    let erasure = tokio::spawn(async move {
        let mut transaction = baukit_erasure::PgUnitOfWork::new(pool.begin().await?);
        adapter.erase(&mut transaction, &owner.to_string()).await?;
        transaction.into_transaction().commit().await
    });
    wait_for_blocked_connection(&db.pool, blocker).await?;
    assert_eq!(
        context
            .outbox
            .enqueue_in_transaction(&mut domain, owner, &[activity(10, None)])
            .await?,
        1
    );
    domain.commit().await?;
    tokio::time::timeout(std::time::Duration::from_secs(5), erasure).await???;
    let rows: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM product_facts WHERE owner_id=$1),
        (SELECT count(*) FROM suite_links WHERE user_id=$1),
        (SELECT count(*) FROM job_outbox WHERE payload->>'link_id'=$2)",
    )
    .bind(owner)
    .bind(link.id.to_string())
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(rows, (0, 0, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn link_job_routes_wait_for_erasure_before_locking_links() -> TestResult {
    let db = common::postgres_database().await?;
    let context = make_context(&db.pool, registry("alpha", "beta", 12340, 12341));
    let app = common::app_with_suite(
        &db.pool,
        module(&db.pool, Arc::clone(&context), Arc::new(Applier::default())),
    );
    for operation in ["test", "replay", "disconnect"] {
        let owner = user(&db.pool, operation).await?;
        let (link, _) = exchange_link(
            &SuiteLinkService::new(Arc::clone(&context)),
            owner,
            None,
            None,
        )
        .await?;
        sqlx::query("UPDATE suite_links SET last_replay_at=NULL WHERE id=$1")
            .bind(link.id)
            .execute(&db.pool)
            .await?;
        let mut erasure = db.pool.begin().await?;
        context.store.lock_ingest_user(&mut erasure, owner).await?;
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *erasure)
            .await?;
        let (method, path) = if operation == "disconnect" {
            ("DELETE", format!("/suite/links/{}", link.id))
        } else {
            ("POST", format!("/suite/links/{}/{operation}", link.id))
        };
        let server = app.clone();
        let request = tokio::spawn(async move {
            call(
                &server,
                method,
                &path,
                Some(&owner.to_string()),
                json!({"since":Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::UTC).date()}),
            )
            .await
            .map_err(|error| error.to_string())
        });
        wait_for_blocked_connection(&db.pool, blocker).await?;
        PostgresSuiteLinkStore::new(db.pool.clone())
            .erase_owner(&mut erasure, owner)
            .await?;
        erasure.commit().await?;
        let response = tokio::time::timeout(std::time::Duration::from_secs(5), request)
            .await??
            .map_err(std::io::Error::other)?;
        assert_eq!(response.0, StatusCode::NOT_FOUND, "{operation}");
        assert_eq!(response.1["error"]["code"], "not_found");
        let jobs: i64 =
            sqlx::query_scalar("SELECT count(*) FROM job_outbox WHERE payload->>'link_id'=$1")
                .bind(link.id.to_string())
                .fetch_one(&db.pool)
                .await?;
        assert_eq!(jobs, 0, "{operation}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn unfenced_product_inserts_and_updates_cannot_enqueue_during_erasure() -> TestResult {
    use baukit_erasure::ProductErasure;

    let db = common::postgres_database().await?;
    sqlx::query("CREATE TABLE product_facts(owner_id uuid PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE, sequence integer NOT NULL)")
        .execute(&db.pool).await?;
    let context = make_context(&db.pool, registry("alpha", "beta", 12340, 12341));
    let peer = Arc::new(ScriptedWebhookReceiver::start().await?);
    for operation in ["insert", "update"] {
        let owner = user(&db.pool, &format!("unfenced-{operation}")).await?;
        let (link, _) = exchange_link(
            &SuiteLinkService::new(Arc::clone(&context)),
            owner,
            None,
            None,
        )
        .await?;
        if operation == "update" {
            sqlx::query("INSERT INTO product_facts(owner_id,sequence) VALUES($1,1)")
                .bind(owner)
                .execute(&db.pool)
                .await?;
        }
        let mut domain = db.pool.begin().await?;
        let statement = if operation == "insert" {
            "INSERT INTO product_facts(owner_id,sequence) VALUES($1,1)"
        } else {
            "UPDATE product_facts SET sequence=2 WHERE owner_id=$1"
        };
        sqlx::query(statement)
            .bind(owner)
            .execute(&mut *domain)
            .await?;
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *domain)
            .await?;
        let adapter = PostgresSuiteErasure::new(
            PostgresSuiteLinkStore::new(db.pool.clone()),
            Arc::new(Identities(db.pool.clone())),
            Arc::new(ProductDeletion {
                peer: Arc::clone(&peer),
                expected_calls: 0,
            }),
        );
        let pool = db.pool.clone();
        let erasure = tokio::spawn(async move {
            let mut transaction = baukit_erasure::PgUnitOfWork::new(pool.begin().await?);
            adapter.erase(&mut transaction, &owner.to_string()).await?;
            transaction.into_transaction().commit().await
        });
        wait_for_blocked_connection(&db.pool, blocker).await?;
        assert_eq!(
            context
                .outbox
                .enqueue_in_transaction(&mut domain, owner, &[activity(10, None)])
                .await
                .expect_err("erasure owns the suite lock"),
            SuiteStoreError::Timeout,
            "{operation}"
        );
        domain.commit().await?;
        tokio::time::timeout(std::time::Duration::from_secs(5), erasure).await???;
        let rows: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM product_facts WHERE owner_id=$1),
            (SELECT count(*) FROM suite_links WHERE user_id=$1),
            (SELECT count(*) FROM job_outbox WHERE payload->>'link_id'=$2)",
        )
        .bind(owner)
        .bind(link.id.to_string())
        .fetch_one(&db.pool)
        .await?;
        assert_eq!(rows, (0, 0, 0), "{operation}");
    }
    Ok(())
}

async fn wait_for_blocked_connection(pool: &PgPool, blocker: i32) -> TestResult {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid)))",
            )
            .bind(blocker)
            .fetch_one(pool)
            .await?;
            if waiting {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn two_cleanups_delivery_failure_and_erasure_do_not_invert_link_and_job_locks() -> TestResult
{
    let (db, context, owner) = authorizer_fixture().await?;
    let (link, _) = exchange_link(
        &SuiteLinkService::new(Arc::clone(&context)),
        owner,
        None,
        None,
    )
    .await?;
    let now = Timestamp::now();
    sqlx::query("UPDATE suite_links SET status='revoked',revoked_at=$2 WHERE id=$1")
        .bind(link.id)
        .bind((now - SignedDuration::from_hours(24 * 31)).to_sqlx())
        .execute(&db.pool)
        .await?;
    let job = PostgresJobStore::new(db.pool.clone())
        .enqueue(NewJob::new(
            SUITE_EVENTS_DELIVER_JOB_TYPE,
            json!({"link_id":link.id}),
            1,
        ))
        .await?
        .job;
    let mut failure = db.pool.begin().await?;
    let failure_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *failure)
        .await?;
    sqlx::query("SELECT id FROM job_outbox WHERE id=$1 FOR UPDATE")
        .bind(job.id)
        .execute(&mut *failure)
        .await?;
    let store = PostgresSuiteLinkStore::new(db.pool.clone());
    let cleanup_store = store.clone();
    let cleanup = tokio::spawn(async move { cleanup_store.cleanup(now).await });
    wait_for_blocked_connection(&db.pool, failure_pid).await?;
    let cleanup_pid: i32 =
        sqlx::query_scalar("SELECT pid FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid))")
            .bind(failure_pid)
            .fetch_one(&db.pool)
            .await?;
    let pool = db.pool.clone();
    let erasure_store = store.clone();
    let erasure = tokio::spawn(async move {
        let mut tx = pool.begin().await?;
        erasure_store.erase_owner(&mut tx, owner).await?;
        tx.commit().await
    });
    wait_for_blocked_connection(&db.pool, cleanup_pid).await?;
    let second =
        tokio::time::timeout(std::time::Duration::from_secs(5), store.cleanup(now)).await??;
    assert_eq!(second, SuiteCleanupOutcome::default());
    tokio::time::timeout(std::time::Duration::from_secs(5),
        sqlx::query("UPDATE job_outbox SET status='failed',failure_reason='permanent',last_error='suite_rejected' WHERE id=$1")
            .bind(job.id).execute(&mut *failure),
    ).await??;
    failure.commit().await?;
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), cleanup).await???;
    assert_eq!(result.revoked_links, 1);
    tokio::time::timeout(std::time::Duration::from_secs(5), erasure).await???;
    let rows: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM suite_links),(SELECT count(*) FROM job_outbox),
        (SELECT count(*) FROM suite_link_codes),(SELECT count(*) FROM suite_link_requests)",
    )
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(rows, (0, 0, 0, 0));
    Ok(())
}

struct OwnerRowApplier;
impl SuiteEventApplier for OwnerRowApplier {
    async fn lock_owner(
        &self,
        tx: &mut sqlx::PgConnection,
        owner: Uuid,
    ) -> Result<(), SuiteStoreError> {
        sqlx::query("SELECT id FROM users WHERE id=$1 FOR NO KEY UPDATE")
            .bind(owner)
            .execute(tx)
            .await
            .map_err(|error| SuiteStoreError::Storage(error.to_string()))?;
        Ok(())
    }
    async fn apply(
        &self,
        tx: &mut sqlx::PgConnection,
        event: SuiteApplyEvent<'_>,
    ) -> Result<AppliedOutcome, SuiteStoreError> {
        Applier::default().apply(tx, event).await
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn ingest_locks_the_product_owner_before_the_link_and_applies_in_that_transaction()
-> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let (link, _) = exchange_link(
        &SuiteLinkService::new(Arc::clone(&context)),
        owner,
        None,
        None,
    )
    .await?;
    let mut product = db.pool.begin().await?;
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *product)
        .await?;
    sqlx::query("SELECT id FROM users WHERE id=$1 FOR NO KEY UPDATE")
        .bind(owner)
        .execute(&mut *product)
        .await?;
    let app = common::app_with_suite(
        &db.pool,
        module(&db.pool, context, Arc::new(OwnerRowApplier)),
    );
    let mut event = activity(5, None).envelope("remote", "beta");
    event.event_type = "beta.activity.completed".into();
    let key = secret(&db.pool, &link).await;
    let ingest = tokio::spawn(async move {
        signed_route(&app, link.id, &event, &key, false)
            .await
            .map_err(|error| error.to_string())
    });
    wait_for_blocked_connection(&db.pool, blocker).await?;
    let mut probe = db.pool.begin().await?;
    sqlx::query("SELECT id FROM suite_links WHERE id=$1 FOR UPDATE NOWAIT")
        .bind(link.id)
        .execute(&mut *probe)
        .await?;
    probe.rollback().await?;
    sqlx::query("UPDATE users SET display_name='after product write' WHERE id=$1")
        .bind(owner)
        .execute(&mut *product)
        .await?;
    product.commit().await?;
    let response = tokio::time::timeout(std::time::Duration::from_secs(5), ingest)
        .await??
        .map_err(std::io::Error::other)?;
    assert_eq!(response.0, StatusCode::ACCEPTED);
    let writes: i64 = sqlx::query_scalar("SELECT count(*) FROM applied_events WHERE owner_id=$1")
        .bind(owner)
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(writes, 1);
    Ok(())
}

struct TypedPayloadApplier;
impl SuiteEventApplier for TypedPayloadApplier {
    async fn apply(
        &self,
        tx: &mut sqlx::PgConnection,
        event: SuiteApplyEvent<'_>,
    ) -> Result<AppliedOutcome, SuiteStoreError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Activity {
            activity_id: Uuid,
            #[serde(
                deserialize_with = "baukit_suite::domain::validation::integer::<_, u32, 1, 10>"
            )]
            minutes: u32,
        }
        let outcome = Applier::default().apply(tx, event).await?;
        let typed: Activity = event.payload.deserialize()?;
        assert!(!typed.activity_id.is_nil());
        assert!((1..=10).contains(&typed.minutes));
        Ok(outcome)
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn typed_payload_rejection_returns_422_and_rolls_back_all_writes() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let (link, _) = exchange_link(
        &SuiteLinkService::new(Arc::clone(&context)),
        owner,
        None,
        None,
    )
    .await?;
    let app = common::app_with_suite(
        &db.pool,
        module(
            &db.pool,
            Arc::clone(&context),
            Arc::new(TypedPayloadApplier),
        ),
    );
    let mut event = activity(24, None).envelope("remote", "beta");
    event.event_type = "beta.activity.completed".into();
    let response =
        signed_route(&app, link.id, &event, &secret(&db.pool, &link).await, false).await?;
    assert_eq!(response.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(response.1["error"]["code"], "suite_payload_invalid");
    assert!(!response.2.contains_key("retry-after"));
    let rows: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM suite_inbound_events),(SELECT count(*) FROM applied_events)",
    )
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(rows, (0, 0));
    assert!(
        context
            .store
            .find_link(link.id)
            .await?
            .expect("link")
            .last_received_at
            .is_none()
    );
    event.payload.insert("minutes".into(), json!(5));
    assert_eq!(
        signed_route(&app, link.id, &event, &secret(&db.pool, &link).await, false)
            .await?
            .0,
        StatusCode::ACCEPTED
    );
    Ok(())
}

struct QuotaApplier(u64);
impl SuiteEventApplier for QuotaApplier {
    async fn apply(
        &self,
        tx: &mut sqlx::PgConnection,
        event: SuiteApplyEvent<'_>,
    ) -> Result<AppliedOutcome, SuiteStoreError> {
        Applier::default().apply(tx, event).await?;
        Err(SuiteStoreError::QuotaExceeded {
            retry_after_seconds: self.0,
        })
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn owner_quota_returns_429_with_retry_after_and_rolls_back_all_writes() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let (link, _) = exchange_link(
        &SuiteLinkService::new(Arc::clone(&context)),
        owner,
        None,
        None,
    )
    .await?;
    let mut event = activity(25, None).envelope("remote", "beta");
    event.event_type = "beta.activity.completed".into();
    for (retry_after_seconds, expected) in [(90, "90"), (0, "1")] {
        let app = common::app_with_suite(
            &db.pool,
            module(
                &db.pool,
                Arc::clone(&context),
                Arc::new(QuotaApplier(retry_after_seconds)),
            ),
        );
        let response =
            signed_route(&app, link.id, &event, &secret(&db.pool, &link).await, false).await?;
        assert_eq!(response.0, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.1["error"]["code"], "suite_quota_exceeded");
        assert_eq!(
            response.2.get("retry-after").expect("retry-after"),
            expected
        );
    }
    let rows: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM suite_inbound_events),(SELECT count(*) FROM applied_events)",
    )
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(rows, (0, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn delivery_maps_401_and_410_then_stops_calling_a_revoked_peer() -> TestResult {
    let db = common::postgres_database().await?;
    let receiver = ScriptedWebhookReceiver::start().await?;
    receiver.push_response(ScriptedWebhookResponse::new(401));
    receiver.push_response(ScriptedWebhookResponse::new(410));
    let port = Url::parse(&receiver.url("/"))?.port().expect("port");
    let context = make_context(&db.pool, registry("alpha", "beta", 12340, port));
    let owner = user(&db.pool, "delivery-revocation").await?;
    let links = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&links, owner, None, None).await?;
    let job = SuiteDeliverJobV1::new(
        link.id,
        activity(5, None).envelope(&owner.to_string(), "alpha"),
        false,
    );
    let delivery = SuiteDeliveryService::new(context);
    assert_eq!(
        delivery.deliver(job.clone(), Timestamp::now()).await?,
        DeliveryAction::Unauthorized
    );
    let attention = links.get(owner, link.id).await?;
    assert_eq!(attention.status, LinkStatus::NeedsAttention);
    assert_eq!(attention.delivery_health, DeliveryHealth::NeedsAttention);
    assert_eq!(
        attention.last_failure_code.as_deref(),
        Some("suite_unauthorized")
    );
    assert_eq!(
        delivery.deliver(job.clone(), Timestamp::now()).await?,
        DeliveryAction::Revoked
    );
    assert_eq!(links.get(owner, link.id).await?.status, LinkStatus::Revoked);
    assert_eq!(receiver.calls(), 2);
    assert_eq!(
        delivery.deliver(job, Timestamp::now()).await?,
        DeliveryAction::LinkRevoked
    );
    assert_eq!(receiver.calls(), 2);
    Ok(())
}

async fn issue_exchange_request(
    service: &SuiteLinkService,
    owner: Uuid,
    client: &str,
    now: jiff::Timestamp,
) -> Result<ExchangeRequest, Box<dyn Error>> {
    let verifier = URL_SAFE_NO_PAD.encode([9_u8; 32]);
    let authorized = service
        .authorize(
            SuiteUser {
                id: owner,
                ..SuiteUser::default()
            },
            AuthorizationRequest {
                client: client.into(),
                state: verifier.clone(),
                code_challenge: pkce_challenge(&verifier)?,
                hint: None,
                automatic: false,
            },
            now,
        )
        .in_system_scope()
        .await?;
    Ok(ExchangeRequest {
        client: client.into(),
        code: query(&authorized.redirect_url, "code"),
        code_verifier: verifier.clone(),
        initiator_link_id: Uuid::now_v7(),
        link_secret: verifier,
        initiator_subject: "remote".into(),
        initiator_suite_subject: None,
        initiator_display_name: None,
    })
}

async fn revoke_jobs(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM job_outbox WHERE job_type = $1")
        .bind(SUITE_LINKS_REVOKE_JOB_TYPE)
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_second_approval_of_one_state_leaves_one_link_and_keeps_it_at_the_peer() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let service = SuiteLinkService::new(context);
    let now = Timestamp::now();
    let first = issue_exchange_request(&service, owner, "beta", now).await?;
    let second = ExchangeRequest {
        initiator_link_id: first.initiator_link_id,
        ..issue_exchange_request(&service, owner, "beta", now).await?
    };
    assert_ne!(first.code, second.code);
    assert!(service.list(owner).await?.is_empty());

    let replaced = service
        .exchange(first, now)
        .in_system_scope()
        .await?
        .link_id;
    let kept = service
        .exchange(second, now)
        .in_system_scope()
        .await?
        .link_id;
    assert_eq!(
        service.get(owner, replaced).await?.status,
        LinkStatus::Revoked
    );
    assert_eq!(service.get(owner, kept).await?.status, LinkStatus::Active);
    assert_eq!(revoke_jobs(&db.pool).await?, 0);

    let reconnect = issue_exchange_request(&service, owner, "beta", now).await?;
    service.exchange(reconnect, now).in_system_scope().await?;
    assert_eq!(service.get(owner, kept).await?.status, LinkStatus::Revoked);
    assert_eq!(revoke_jobs(&db.pool).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn failed_exchange_budget_counts_every_invalid_code_and_allows_a_fresh_valid_code()
-> TestResult {
    let (db, mut context, owner) = authorizer_fixture().await?;
    let limiter = Arc::new(FixedWindowLimiter::default());
    Arc::get_mut(&mut context).expect("context").limiter =
        TestLimiter::Fixed(Arc::<FixedWindowLimiter>::clone(&limiter));
    let service = SuiteLinkService::new(context);
    let now = Timestamp::now();
    let valid = issue_exchange_request(&service, owner, "beta", now).await?;
    let mut unknown = valid.clone();
    unknown.code = URL_SAFE_NO_PAD.encode([8_u8; 32]);
    let expired =
        issue_exchange_request(&service, owner, "beta", now - SignedDuration::from_secs(61))
            .await?;
    let mut wrong_client = issue_exchange_request(&service, owner, "hebkit", now).await?;
    wrong_client.client = "beta".into();
    let mut wrong_verifier = valid;
    wrong_verifier.code_verifier = URL_SAFE_NO_PAD.encode([7_u8; 32]);
    let invalid = [unknown, expired, wrong_client, wrong_verifier];
    for index in 0..SUITE_EXCHANGE_FAILURE_LIMIT {
        let request = invalid[usize::try_from(index)? % invalid.len()].clone();
        assert_eq!(
            service
                .exchange(request, now)
                .await
                .expect_err("invalid code")
                .code(),
            "suite_code_invalid"
        );
        assert_eq!(
            limiter.counts.lock().expect("counts")["suite:exchange:beta"],
            u64::from(index + 1)
        );
    }
    for request in &invalid {
        assert!(matches!(
            service.exchange(request.clone(), now).await,
            Err(SuiteServiceError::RateLimited(60))
        ));
    }
    let fresh = issue_exchange_request(&service, owner, "beta", now).await?;
    let completed = service.exchange(fresh, now).await?;
    assert_eq!(
        service.get(owner, completed.link_id).await?.status,
        LinkStatus::Active
    );
    assert_eq!(
        limiter.counts.lock().expect("counts")["suite:exchange:beta"],
        20
    );
    assert_eq!(limiter.calls.lock().expect("calls").len(), 24);
    let links: i64 = sqlx::query_scalar("SELECT count(*) FROM suite_links")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(links, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn probes_migration_drops_sql_accounting_and_schedules_disabled_links() -> TestResult {
    let db = common::postgres_database_before_probes().await?;
    let owner = user(&db.pool, "suite-upgrade").await?;
    let (disabled, degraded) = (Uuid::now_v7(), Uuid::now_v7());
    for (link, peer, health, failures) in [
        (disabled, "beta", "disabled", 20),
        (degraded, "gamma", "degraded", 3),
    ] {
        sqlx::query("INSERT INTO suite_links(id,user_id,peer_app,role,remote_link_id,remote_subject,secret_ciphertext,secret_nonce,secret_key_version,sends,receives,delivery_health,consecutive_failures) VALUES($1,$2,$3,'authorizer',$4,'remote',$5,$6,1,'{}','{}',$7,$8)")
            .bind(link).bind(owner).bind(peer).bind(Uuid::now_v7()).bind(vec![1u8]).bind(vec![2u8]).bind(health).bind(failures)
            .execute(&db.pool).await?;
    }
    for migration in [
        SUITE_DELIVERY_PROBES_MIGRATION_SQL,
        SUITE_VALIDATE_LINK_CHECKS_MIGRATION_SQL,
    ] {
        sqlx::raw_sql(migration).execute(&db.pool).await?;
    }
    let unvalidated: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_constraint WHERE conrelid = 'suite_links'::regclass AND contype = 'c' AND NOT convalidated",
    )
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(unvalidated, 0, "007 validates every link check");
    let accounting: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('suite_failed_delivery_jobs')::text")
            .fetch_one(&db.pool)
            .await?;
    assert_eq!(accounting, None);
    let (failures, probe) = delivery_failures(&db.pool, disabled).await?;
    assert_eq!(failures, 20);
    assert!(probe.is_some());
    assert_eq!(delivery_failures(&db.pool, degraded).await?, (3, None));

    let jobs = PostgresJobStore::new(db.pool.clone());
    let job = jobs
        .enqueue(NewJob::new(
            SUITE_EVENTS_DELIVER_JOB_TYPE,
            json!({"link_id":degraded}),
            1,
        ))
        .await?
        .job;
    sqlx::query("UPDATE job_outbox SET status='failed',failure_reason='permanent',last_error='suite_rejected' WHERE id=$1")
        .bind(job.id).execute(&db.pool).await?;
    assert_eq!(
        delivery_failures(&db.pool, degraded).await?.0,
        3,
        "failed jobs no longer count in SQL"
    );
    sqlx::query("UPDATE suite_links SET consecutive_failures=21 WHERE id=$1")
        .bind(degraded)
        .execute(&db.pool)
        .await
        .map_err(|error| format!("the counter is no longer capped in SQL: {error}"))?;
    Ok(())
}

async fn delivery_failures(
    pool: &PgPool,
    link: Uuid,
) -> Result<(i32, Option<jiff_sqlx::Timestamp>), sqlx::Error> {
    sqlx::query_as("SELECT consecutive_failures, next_probe_at FROM suite_links WHERE id = $1")
        .bind(link)
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn cleanup_does_not_wait_for_an_owner_without_cleanup_work() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let service = SuiteLinkService::new(Arc::clone(&context));
    let (expired, _) = exchange_link(&service, owner, None, None).await?;
    let recent_owner = user(&db.pool, "recent-owner").await?;
    let (recent, _) = exchange_link(&service, recent_owner, None, None).await?;
    let now = Timestamp::now();
    sqlx::query("UPDATE suite_links SET created_at=$2 WHERE id=$1")
        .bind(expired.id)
        .bind((now - SignedDuration::from_hours(24 * 8)).to_sqlx())
        .execute(&db.pool)
        .await?;
    let mut busy = db.pool.begin().await?;
    context
        .store
        .lock_ingest_user(&mut busy, recent_owner)
        .await?;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        context.store.cleanup(now),
    )
    .await??;
    assert_eq!(result.unused_links, 1);
    assert_eq!(
        service.get(owner, expired.id).await?.status,
        LinkStatus::Revoked
    );
    assert_eq!(
        context
            .store
            .find_link(recent.id)
            .await?
            .expect("recent link")
            .status,
        LinkStatus::Active
    );
    busy.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL for suite link requests"]
async fn start_preserves_default_and_hosted_authorize_paths_and_protocol_parameters() -> TestResult
{
    let db = common::postgres_database().await?;
    let owner = user(&db.pool, "hosted-owner").await?;
    for hosted in [
        None,
        Some("https://account.example/portal/suite/authorize/beta/"),
    ] {
        let mut peer = PeerUrls::new("https://beta.example/api/v1", "https://beta.example");
        if let Some(url) = hosted {
            peer = peer.with_authorize_url(url);
        }
        let registry = Arc::new(PeerRegistry::new(
            "alpha",
            PEERS,
            PeerRegistrySettings::default()
                .with_public_urls("https://alpha.example/api/v1", "https://alpha.example")
                .with_peer("beta", peer),
        )?);
        let context = make_context(&db.pool, registry);
        let service = SuiteLinkService::new(Arc::clone(&context));
        let response = service
            .start(
                SuiteUser {
                    id: owner,
                    suite_subject: Some("shared|subject-17".into()),
                    display_name: None,
                },
                LinkStartRequest {
                    peer_app: "beta".into(),
                    state_nonce: "client-nonce".into(),
                    return_url: "https://alpha.example/suite/linked".into(),
                },
                Timestamp::now(),
            )
            .in_system_scope()
            .await?;
        let url = Url::parse(&response.authorize_url)?;
        let state = query(&response.authorize_url, "state");
        let request = context
            .store
            .find_request_by_state_hash({
                use sha2::Digest as _;
                sha2::Sha256::digest(state.as_bytes()).into()
            })
            .await?
            .ok_or("missing request")?;
        let verifier = opened(
            &db.pool,
            response.request_id,
            "pkce_verifier",
            &request.verifier,
        )
        .await?;
        let verifier = std::str::from_utf8(&verifier)?;
        let mut expected = Url::parse(hosted.unwrap_or("https://beta.example/suite/authorize"))?;
        expected
            .query_pairs_mut()
            .append_pair("client", "alpha")
            .append_pair("state", &state)
            .append_pair("code_challenge", &pkce_challenge(verifier)?)
            .append_pair("hint", &hint_for("shared|subject-17"))
            .append_pair("hint_domain", "shared");
        assert_eq!(response.authorize_url, expected.as_str());
        assert_eq!(url.query_pairs().count(), 5);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL for owner-scoped suite reads"]
async fn read_only_link_service_port_keeps_owner_isolation() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let other = user(&db.pool, "reader-other-owner").await?;
    let service = SuiteLinkService::new(context);
    let (owned, _) = exchange_link(&service, owner, None, None).await?;
    let (foreign, _) = exchange_link(&service, other, None, None).await?;
    let reader: &SuiteLinkService = &service;
    for (owner, id) in [(owner, owned.id), (other, foreign.id)] {
        let links = reader.list(owner).await?;
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].id, id);
        assert_eq!(links[0].user_id, owner);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn foreign_owner_lookup_returns_none_and_leaves_the_link_untouched() -> TestResult {
    let db = common::postgres_database().await?;
    let context = make_context(&db.pool, registry("alpha", "beta", 12340, 12341));
    let owner = user(&db.pool, "suite-owner-a").await?;
    let stranger = user(&db.pool, "suite-owner-b").await?;
    let links = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&links, owner, None, None).await?;
    let snapshot = || async {
        sqlx::query_as::<_, (i32, jiff_sqlx::Timestamp)>(
            "SELECT consecutive_failures, updated_at FROM suite_links WHERE id=$1",
        )
        .bind(link.id)
        .fetch_one(&db.pool)
        .await
    };
    let before = snapshot().await?;
    assert!(
        context
            .store
            .find_link_for_owner(link.id, stranger)
            .await?
            .is_none()
    );
    assert_eq!(snapshot().await?, before);
    let own = context.store.find_link_for_owner(link.id, owner).await?;
    assert_eq!(own.map(|found| found.id), Some(link.id));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn link_id_routes_deny_a_second_principal_and_leave_the_link_untouched() -> TestResult {
    let db = common::postgres_database().await?;
    let context = make_context(&db.pool, registry("alpha", "beta", 12340, 12341));
    let app = common::app_with_suite(
        &db.pool,
        module(&db.pool, Arc::clone(&context), Arc::new(Applier::default())),
    );
    let owner = user(&db.pool, "link-route-owner").await?;
    let stranger = user(&db.pool, "link-route-stranger").await?;
    let (link, _) = exchange_link(
        &SuiteLinkService::new(Arc::clone(&context)),
        owner,
        None,
        None,
    )
    .await?;
    let token = stranger.to_string();
    let base = format!("/suite/links/{}", link.id);
    let for_method = |method: &str| match method {
        "PATCH" => json!({"shareXp":false}),
        _ => json!({"since":Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::UTC).date()}),
    };
    for (method, path) in [
        ("GET", base.clone()),
        ("PATCH", base.clone()),
        ("DELETE", base.clone()),
        ("POST", format!("{base}/test")),
        ("POST", format!("{base}/reenable")),
        ("POST", format!("{base}/replay")),
        ("GET", format!("{base}/deliveries")),
    ] {
        let response = call(&app, method, &path, Some(&token), for_method(method)).await?;
        assert_eq!(response.0, StatusCode::NOT_FOUND, "{method} {path}");
        assert_eq!(response.1["error"]["code"], "not_found", "{method} {path}");
    }
    let stored = context
        .store
        .find_link_for_owner(link.id, owner)
        .await?
        .ok_or("owner link is missing")?;
    assert_eq!(stored.status, LinkStatus::Active);
    assert_eq!(stored.share_xp, link.share_xp);
    assert_eq!(stored.updated_at, link.updated_at);
    let jobs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM job_outbox WHERE payload->>'link_id'=$1")
            .bind(link.id.to_string())
            .fetch_one(&db.pool)
            .await?;
    assert_eq!(jobs, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn link_store_writes_by_id_deny_a_second_principal() -> TestResult {
    let db = common::postgres_database().await?;
    let context = make_context(&db.pool, registry("alpha", "beta", 12340, 12341));
    let owner = user(&db.pool, "link-store-owner").await?;
    let stranger = user(&db.pool, "link-store-stranger").await?;
    let (link, _) = exchange_link(
        &SuiteLinkService::new(Arc::clone(&context)),
        owner,
        None,
        None,
    )
    .await?;
    let store = &context.store;
    let now = Timestamp::now();
    let mut tx = store.begin_transaction().in_system_scope().await?;
    assert_eq!(
        store
            .link_for_update(&mut tx, stranger, link.id)
            .await
            .err(),
        Some(SuiteStoreError::NotFound)
    );
    assert_eq!(
        store
            .revoke_in_transaction(&mut tx, stranger, link.id, now)
            .await
            .err(),
        Some(SuiteStoreError::NotFound)
    );
    store.commit_transaction(tx).await?;
    assert_eq!(
        store
            .record_delivery(stranger, link.id, DeliveryAction::Revoked, now)
            .await
            .err(),
        Some(SuiteStoreError::NotFound)
    );
    assert_eq!(
        store.replay_retry_after(stranger, link.id, now).await.err(),
        Some(SuiteStoreError::NotFound)
    );
    let status: String = sqlx::query_scalar("SELECT status FROM suite_links WHERE id=$1")
        .bind(link.id)
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(status, "active");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn disabled_links_receive_events_once_the_outbox_clock_reaches_the_probe() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let service = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&service, owner, None, None).await?;
    let now = Timestamp::now();
    for _ in 0..SUITE_CIRCUIT_FAILURES {
        context
            .store
            .record_delivery(owner, link.id, DeliveryAction::Retry { after: None }, now)
            .await?;
    }
    let due = service
        .get(owner, link.id)
        .await?
        .next_probe_at
        .ok_or("probe scheduled")?;
    let enqueued_at = |at: Timestamp| {
        let outbox = make_outbox(db.pool.clone(), &context, true)
            .with_clock(baukit_test::SimClock::starting_at(at));
        let context = Arc::clone(&context);
        async move {
            let mut tx = context.store.begin_transaction().in_system_scope().await?;
            let count = outbox
                .enqueue_in_transaction(&mut tx, owner, &[activity(3, None)])
                .await?;
            context.store.commit_transaction(tx).await?;
            Ok::<_, Box<dyn Error>>(count)
        }
    };
    assert_eq!(enqueued_at(now).await?, 0);
    assert_eq!(enqueued_at(due).await?, 1);
    Ok(())
}
