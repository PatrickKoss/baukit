#![cfg(test)]
use std::{
    fs,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use baukit_ratelimit::RedisRateLimitStore;
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
use redis::{
    aio::MultiplexedConnection,
    sentinel::{SentinelClient, SentinelServerType},
};
use rustls::{
    RootCertStore, ServerConfig,
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, pem::PemObject as _},
    server::WebPkiClientVerifier,
};
use support::{
    LiveConfig, MASTER_NAME, TestResult, decide, decide_until, fake_redis::FakeRedis, wait_until,
};
use tokio::net::TcpSocket;
use tokio_rustls::TlsAcceptor;

use crate::support;

const USER: &str = "app";
const CLOSE_NOTICE: Duration = Duration::from_millis(300);
const SHORT_BUDGET: Duration = Duration::from_millis(200);

fn url(redis: &FakeRedis) -> String {
    format!("redis://127.0.0.1:{}/", redis.port())
}

fn sentinel_url(sentinel: &FakeRedis) -> String {
    format!(
        "redis+sentinel://127.0.0.1:{}/{MASTER_NAME}",
        sentinel.port()
    )
}

#[tokio::test]
async fn a_changed_password_replaces_the_connection_without_a_failed_decision() -> TestResult {
    let redis = FakeRedis::start(&["one", "two"]).await?;
    let config = LiveConfig::with_password(&url(&redis), USER, "one")?;
    let store = config.connect().await?;
    decide(&store).await?;

    config.change_password("two")?;
    decide_until(&store, async || {
        Ok(redis.accepted("two") && redis.open_connections() == 1)
    })
    .await?;
    redis.set_passwords(&["two"]);
    decide(&store).await?;
    assert_eq!(redis.logins().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_changed_url_replaces_the_connection() -> TestResult {
    let old = FakeRedis::start(&["one"]).await?;
    let new = FakeRedis::start(&["p%two"]).await?;
    let config = LiveConfig::load(&[(
        "REDIS_URL",
        &format!("redis://{USER}:one@127.0.0.1:{}/", old.port()),
    )])?;
    let store = config.connect().await?;

    config.change(&[(
        "REDIS_URL",
        &format!("redis://{USER}:p%25two@127.0.0.1:{}/", new.port()),
    )])?;
    decide_until(&store, async || Ok(new.accepted("p%two"))).await
}

#[tokio::test]
async fn a_refused_password_keeps_the_old_connection_and_is_tried_again() -> TestResult {
    let redis = FakeRedis::start(&["one"]).await?;
    let config = LiveConfig::with_password(&url(&redis), USER, "one")?;
    let store = config.connect().await?;

    config.change_password("two")?;
    decide_until(&store, async || {
        Ok(redis.logins().iter().any(|login| !login.accepted))
    })
    .await?;

    redis.set_passwords(&["one", "two"]);
    decide_until(&store, async || Ok(redis.accepted("two"))).await
}

#[tokio::test]
async fn decisions_do_not_wait_for_the_new_connection() -> TestResult {
    let redis = FakeRedis::start(&["one", "two"]).await?;
    let config = LiveConfig::with_password(&url(&redis), USER, "one")?;
    let store = config.connect().await?;

    redis.stall_logins(true);
    config.change_password("two")?;
    wait_until(|| redis.logins().len() == 2).await?;
    let before = redis.evals();
    decide(&store).await?;
    assert_eq!(redis.evals(), before + 1);
    assert_eq!(redis.open_connections(), 2, "the login is still pending");

    redis.stall_logins(false);
    decide_until(&store, async || Ok(redis.logins().len() == 3)).await
}

#[tokio::test]
async fn a_connection_closed_while_idle_costs_one_login_and_no_decision() -> TestResult {
    let redis = FakeRedis::start(&["one"]).await?;
    let config = LiveConfig::with_password(&url(&redis), USER, "one")?;
    let store = config.connect().await?;
    decide(&store).await?;

    redis.close_connections();
    tokio::time::sleep(CLOSE_NOTICE).await;
    let (first, second, third) = tokio::join!(decide(&store), decide(&store), decide(&store));
    first.and(second).and(third)?;
    assert_eq!(redis.logins().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_reconnect_uses_the_current_password() -> TestResult {
    let redis = FakeRedis::start(&["one"]).await?;
    let config = LiveConfig::with_password(&url(&redis), USER, "one")?;
    let store = config.connect().await?;

    config.change_password("two")?;
    redis.set_passwords(&["two"]);
    redis.close_connections();
    tokio::time::sleep(CLOSE_NOTICE).await;
    decide(&store).await
}

#[tokio::test]
async fn a_decision_that_may_have_run_is_not_sent_again() -> TestResult {
    let master = FakeRedis::start(&["one"]).await?;
    let sentinel = FakeRedis::start_sentinel(&master).await?;
    for url in [url(&master), sentinel_url(&sentinel)] {
        let config = LiveConfig::with_password(&url, USER, "one")?;
        let store = config.connect().await?;
        let before = master.evals();

        master.close_on_next_eval();
        decide(&store).await.expect_err("the reply never came");
        assert_eq!(master.evals(), before + 1);

        decide(&store).await?;
        assert_eq!(master.evals(), before + 2);
    }
    Ok(())
}

#[tokio::test]
async fn a_failover_logs_in_to_the_new_master_with_the_current_password() -> TestResult {
    let old = FakeRedis::start(&["one"]).await?;
    let new = FakeRedis::start(&["two", "three"]).await?;
    let sentinel = FakeRedis::start_sentinel(&old).await?;
    let config = LiveConfig::with_password(&sentinel_url(&sentinel), USER, "one")?;
    let store = config.connect().await?;
    decide(&store).await?;

    config.change_password("two")?;
    sentinel.set_master(&new);
    old.close_connections();
    tokio::time::sleep(CLOSE_NOTICE).await;
    decide(&store).await?;
    assert!(new.accepted("two"));

    config.change_password("three")?;
    decide_until(&store, async || Ok(new.accepted("three"))).await
}

#[tokio::test]
async fn a_degraded_store_connects_with_the_current_password() -> TestResult {
    let socket = TcpSocket::new_v4()?;
    socket.bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
    let url = format!("redis://{}/", socket.local_addr()?);
    let config = LiveConfig::with_password(&url, USER, "one")?;
    let store = RedisRateLimitStore::connect_or_degraded(
        config.options.redis_connection_settings(),
        SHORT_BUDGET,
    )
    .await?;
    assert!(!store.is_connected());

    config.change_password("two")?;
    let redis = FakeRedis::serve(socket.listen(16)?, &["two", "three"])?;
    wait_until(|| store.is_connected()).await?;
    decide(&store).await?;

    config.change_password("three")?;
    decide_until(&store, async || Ok(redis.accepted("three"))).await
}

#[tokio::test]
async fn the_last_clone_closes_the_connection() -> TestResult {
    let redis = FakeRedis::start(&["one"]).await?;
    let config = LiveConfig::with_password(&url(&redis), USER, "one")?;
    let store = config.connect().await?;
    let clone = store.clone();
    drop(store);
    decide(&clone).await?;
    drop(clone);
    wait_until(|| redis.open_connections() == 0).await
}

struct TestCa {
    issuer: Issuer<'static, KeyPair>,
    pem: String,
}

struct Identity {
    cert: String,
    key: KeyPair,
}

impl Identity {
    fn der(&self) -> TestResult<CertificateDer<'static>> {
        Ok(CertificateDer::from_pem_slice(self.cert.as_bytes())?)
    }
}

impl TestCa {
    fn new() -> TestResult<Self> {
        let key = KeyPair::generate()?;
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let pem = params.self_signed(&key)?.pem();
        Ok(Self {
            issuer: Issuer::new(params, key),
            pem,
        })
    }

    fn issue(&self, common_name: &str) -> TestResult<Identity> {
        let key = KeyPair::generate()?;
        let mut params = CertificateParams::new(vec!["localhost".to_owned()])?;
        params
            .distinguished_name
            .push(DnType::CommonName, common_name);
        let cert = params.signed_by(&key, &self.issuer)?.pem();
        Ok(Identity { cert, key })
    }

    /// A server certificate from this CA. Clients may show a certificate from it as well.
    fn acceptor(&self) -> TestResult<TlsAcceptor> {
        let server = self.issue("localhost")?;
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from_pem_slice(self.pem.as_bytes())?)?;
        let clients =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
                .allow_unauthenticated()
                .build()?;
        let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(server.key.serialize_der()));
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_client_cert_verifier(clients)
            .with_single_cert(vec![server.der()?], key)?;
        Ok(TlsAcceptor::from(Arc::new(config)))
    }
}

#[tokio::test]
async fn a_changed_ca_file_replaces_the_connection() -> TestResult {
    let (old, new) = (TestCa::new()?, TestCa::new()?);
    let redis = FakeRedis::start_tls(old.acceptor()?).await?;
    let ca_file = tempfile::NamedTempFile::new()?;
    fs::write(ca_file.path(), &old.pem)?;
    let config = LiveConfig::load(&[
        (
            "REDIS_URL",
            &format!("rediss://localhost:{}/", redis.port()),
        ),
        (
            "REDIS_CA_FILE",
            ca_file.path().to_str().ok_or("temporary path")?,
        ),
    ])?;
    let store = config.connect().await?;
    decide(&store).await?;

    redis.set_tls(new.acceptor()?);
    fs::write(ca_file.path(), &new.pem)?;
    decide_until(&store, async || Ok(redis.logins().len() == 2)).await
}

#[tokio::test]
async fn a_server_with_a_foreign_certificate_never_gets_the_new_password() -> TestResult {
    let (ca, foreign) = (TestCa::new()?, TestCa::new()?);
    let redis = FakeRedis::start_tls(ca.acceptor()?).await?;
    redis.set_passwords(&["one", "two"]);
    let ca_file = tempfile::NamedTempFile::new()?;
    fs::write(ca_file.path(), &ca.pem)?;
    let config = LiveConfig::load(&[
        (
            "REDIS_URL",
            &format!("rediss://localhost:{}/", redis.port()),
        ),
        (
            "REDIS_CA_FILE",
            ca_file.path().to_str().ok_or("temporary path")?,
        ),
        ("REDIS_CREDENTIALS__METHOD", "password"),
        ("REDIS_CREDENTIALS__USERNAME", USER),
        ("REDIS_CREDENTIALS__PASSWORD", "one"),
    ])?;
    let store = config.connect().await?;

    redis.set_tls(foreign.acceptor()?);
    config.change_password("two")?;
    decide_until(&store, async || Ok(redis.refused_handshakes() > 0)).await?;
    assert_eq!(redis.logins().len(), 1);

    redis.set_tls(ca.acceptor()?);
    decide_until(&store, async || Ok(redis.accepted("two"))).await
}

#[tokio::test]
async fn a_changed_client_certificate_replaces_the_connection() -> TestResult {
    let ca = TestCa::new()?;
    let redis = FakeRedis::start_tls(ca.acceptor()?).await?;
    let ca_file = tempfile::NamedTempFile::new()?;
    fs::write(ca_file.path(), &ca.pem)?;
    let (old, new) = (ca.issue(USER)?, ca.issue(USER)?);
    let config = LiveConfig::load(&[
        (
            "REDIS_URL",
            &format!("rediss://localhost:{}/", redis.port()),
        ),
        (
            "REDIS_CA_FILE",
            ca_file.path().to_str().ok_or("temporary path")?,
        ),
        ("REDIS_CREDENTIALS__METHOD", "client_certificate"),
        ("REDIS_CREDENTIALS__USERNAME", USER),
        ("REDIS_CREDENTIALS__CERT", &old.cert),
        ("REDIS_CREDENTIALS__KEY", &old.key.serialize_pem()),
    ])?;
    let store = config.connect().await?;
    decide(&store).await?;

    config.change(&[
        ("REDIS_CREDENTIALS__CERT", &new.cert),
        ("REDIS_CREDENTIALS__KEY", &new.key.serialize_pem()),
    ])?;
    decide_until(&store, async || Ok(redis.logins().len() == 2)).await?;

    let shown = redis
        .logins()
        .into_iter()
        .map(|login| (login.client_certificate, login.password))
        .collect::<Vec<_>>();
    assert_eq!(shown, [(Some(old.der()?), None), (Some(new.der()?), None)]);
    Ok(())
}

async fn acl_set_user(admin: &mut MultiplexedConnection, rules: &[&str]) -> TestResult {
    redis::cmd("ACL")
        .arg("SETUSER")
        .arg(USER)
        .arg(rules)
        .query_async::<()>(admin)
        .await?;
    Ok(())
}

async fn create_user(admin: &mut MultiplexedConnection, password: &str) -> TestResult {
    let password = format!(">{password}");
    acl_set_user(admin, &["on", &password, "~*", "+@all"]).await
}

/// Redis does not close the sessions of a removed password itself. `ACL LOAD` does.
async fn kill_user_sessions(admin: &mut MultiplexedConnection) -> TestResult<u32> {
    Ok(redis::cmd("CLIENT")
        .arg("KILL")
        .arg("USER")
        .arg(USER)
        .query_async(admin)
        .await?)
}

async fn user_session_ids(admin: &mut MultiplexedConnection) -> TestResult<Vec<String>> {
    let clients: String = redis::cmd("CLIENT").arg("LIST").query_async(admin).await?;
    let user = format!("user={USER}");
    Ok(clients
        .lines()
        .filter(|client| client.split(' ').any(|field| field == user))
        .filter_map(|client| client.split(' ').next().map(str::to_owned))
        .collect())
}

/// Adds the password `two`, changes the file, waits for the new session and removes `one`.
async fn rotate_password(
    admin: &mut MultiplexedConnection,
    config: &LiveConfig,
    store: &RedisRateLimitStore,
) -> TestResult {
    decide(store).await?;
    let old_sessions = user_session_ids(admin).await?;
    assert_eq!(old_sessions.len(), 1);

    acl_set_user(admin, &[">two"]).await?;
    config.change_password("two")?;
    decide_until(store, async || {
        let sessions = user_session_ids(admin).await?;
        Ok(sessions.len() == 1 && sessions != old_sessions)
    })
    .await?;

    acl_set_user(admin, &["<one"]).await?;
    for _ in 0..10 {
        decide(store).await?;
    }
    assert_eq!(kill_user_sessions(admin).await?, 1);
    tokio::time::sleep(CLOSE_NOTICE).await;
    decide(store).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_rotated_acl_password_fails_no_decision() -> TestResult {
    let fixture = baukit_test::RedisTestOptions::new()
        .with_own_container("mutates server-wide Redis ACL users and kills client sessions")
        .start()
        .await?;
    let mut admin = redis::Client::open(fixture.connection_url())?
        .get_multiplexed_async_connection()
        .await?;
    create_user(&mut admin, "one").await?;
    let config = LiveConfig::with_password(fixture.connection_url(), USER, "one")?;
    let store = config.connect().await?;

    rotate_password(&mut admin, &config, &store).await
}

async fn sentinel_admin(url: &str) -> TestResult<MultiplexedConnection> {
    let (sentinel, master_name) = url
        .trim_start_matches("redis+sentinel://")
        .split_once('/')
        .ok_or("fixture URL has no master name")?;
    let mut client = SentinelClient::build(
        vec![format!("redis://{sentinel}/")],
        master_name,
        None,
        SentinelServerType::Master,
    )?;
    Ok(client.get_async_connection().await?)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_rotated_acl_password_fails_no_decision_after_a_failover() -> TestResult {
    let fixture = baukit_test::start_redis_sentinel().await?;
    create_user(&mut sentinel_admin(fixture.connection_url()).await?, "one").await?;
    let config = LiveConfig::with_password(fixture.connection_url(), USER, "one")?;
    let store = config.connect().await?;
    decide(&store).await?;

    let original_master = fixture.master_address().await?;
    fixture.request_failover().await?;
    fixture.stop_master().await?;
    fixture.wait_for_failover(&original_master).await?;
    let mut admin = sentinel_admin(fixture.connection_url()).await?;
    create_user(&mut admin, "one").await?;
    let _dead_master = decide(&store).await;

    rotate_password(&mut admin, &config, &store).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_expired_login_costs_one_reconnect_and_no_decision() -> TestResult {
    let fixture = baukit_test::RedisTestOptions::new()
        .with_own_container("mutates server-wide Redis ACL users and kills client sessions")
        .start()
        .await?;
    let mut admin = redis::Client::open(fixture.connection_url())?
        .get_multiplexed_async_connection()
        .await?;
    create_user(&mut admin, "one").await?;
    let config = LiveConfig::with_password(fixture.connection_url(), USER, "one")?;
    let store = config.connect().await?;
    decide(&store).await?;

    assert_eq!(kill_user_sessions(&mut admin).await?, 1);
    tokio::time::sleep(CLOSE_NOTICE).await;
    for _ in 0..10 {
        decide(&store).await?;
    }
    assert_eq!(user_session_ids(&mut admin).await?.len(), 1);
    Ok(())
}
