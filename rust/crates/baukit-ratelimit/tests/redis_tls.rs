#![cfg(test)]
use std::{error::Error, io::Write as _, net::Ipv4Addr, path::Path, sync::Arc, time::Duration};

use baukit_ratelimit::{
    Quota, RateLimitStore as _, RateLimitStoreError, RedisConnectionSettings, RedisRateLimitStore,
    StartupError,
};
use baukit_test::{REDIS_IMAGE_TAG, container_labels, start_with_stable_ports};
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
use rustls::{
    ServerConfig,
    crypto::aws_lc_rs,
    pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
};
use tempfile::NamedTempFile;
use testcontainers::{
    ContainerAsync, ContainerRequest, GenericImage, ImageExt as _,
    core::{ExecCommand, IntoContainerPort as _, WaitFor},
};
use tokio::{net::TcpListener, time::Instant};
use tokio_rustls::TlsAcceptor;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const MASTER_NAME: &str = "mymaster";
const STARTUP_BUDGET: Duration = Duration::from_secs(60);
const FAIL_FAST_LIMIT: Duration = Duration::from_secs(30);
const FAILOVER_TIMEOUT: Duration = Duration::from_secs(90);
const POLL_INTERVAL: Duration = Duration::from_millis(200);
const TLS_OPTIONS: &str = "port 0\nbind 0.0.0.0\nprotected-mode no\n\
    tls-cert-file /tls/tls.crt\ntls-key-file /tls/tls.key\ntls-ca-cert-file /tls/ca.crt\n\
    tls-auth-clients no\ntls-replication yes\n";

struct TestCa {
    issuer: Issuer<'static, KeyPair>,
    file: NamedTempFile,
    pem: String,
}

struct ServerCertificate {
    certificate: rcgen::Certificate,
    key: KeyPair,
}

impl TestCa {
    fn new(common_name: &str) -> TestResult<Self> {
        let key = KeyPair::generate()?;
        let mut params = CertificateParams::default();
        params
            .distinguished_name
            .push(DnType::CommonName, common_name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let pem = params.self_signed(&key)?.pem();
        let mut file = NamedTempFile::new()?;
        file.write_all(pem.as_bytes())?;
        Ok(Self {
            issuer: Issuer::new(params, key),
            file,
            pem,
        })
    }

    fn path(&self) -> &Path {
        self.file.path()
    }

    fn issue(&self, subject_alt_name: &str) -> TestResult<ServerCertificate> {
        let key = KeyPair::generate()?;
        let certificate = CertificateParams::new(vec![subject_alt_name.to_owned()])?
            .signed_by(&key, &self.issuer)?;
        Ok(ServerCertificate { certificate, key })
    }
}

async fn connect(
    url: &str,
    ca: &TestCa,
) -> Result<RedisRateLimitStore, StartupError<RateLimitStoreError>> {
    let settings = RedisConnectionSettings::new(url).with_ca_file(ca.path());
    RedisRateLimitStore::connect_with_backoff(settings, STARTUP_BUDGET).await
}

async fn assert_certificate_refused(url: &str, ca: &TestCa, reason: &str) {
    let started = Instant::now();
    let error = connect(url, ca)
        .await
        .expect_err("certificate must be refused");
    assert!(matches!(error, StartupError::Permanent(_)), "{error}");
    assert!(error.to_string().contains(reason), "{error}");
    assert!(started.elapsed() < FAIL_FAST_LIMIT);
}

async fn assert_enforces_quota(store: &RedisRateLimitStore, key: &str) -> TestResult {
    let quota = Quota::new(1, Duration::from_secs(60), 0)?;
    assert!(store.check_and_consume(key, quota).await?.allowed);
    assert!(!store.check_and_consume(key, quota).await?.allowed);
    Ok(())
}

async fn tls_listener(certificate: ServerCertificate) -> TestResult<u16> {
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(certificate.key.serialize_der()));
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![certificate.certificate.der().clone()], key)?;
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let _ = acceptor.accept(stream).await;
        }
    });
    Ok(port)
}

#[tokio::test]
async fn refused_certificates_fail_startup_at_once() -> TestResult {
    let ca = TestCa::new("server CA")?;
    let other_ca = TestCa::new("other CA")?;
    let port = tls_listener(ca.issue("redis.example")?).await?;
    let direct = format!("rediss://127.0.0.1:{port}/");
    let sentinel = format!("rediss+sentinel://127.0.0.1:{port}/{MASTER_NAME}");
    tokio::join!(
        assert_certificate_refused(&direct, &other_ca, "UnknownIssuer"),
        assert_certificate_refused(&direct, &ca, "not valid for name"),
        assert_certificate_refused(&sentinel, &other_ca, "UnknownIssuer"),
        assert_certificate_refused(&sentinel, &ca, "not valid for name"),
    );
    Ok(())
}

#[tokio::test]
async fn ca_file_with_a_plain_url_is_refused() -> TestResult {
    let ca = TestCa::new("server CA")?;
    for url in [
        "redis://127.0.0.1:6379/",
        "redis+sentinel://127.0.0.1:26379/mymaster",
    ] {
        let error = connect(url, &ca)
            .await
            .expect_err("plain URL with a CA file");
        assert!(matches!(error, StartupError::Permanent(_)), "{error}");
    }
    Ok(())
}

fn redis_tls_request(
    ca: &TestCa,
    certificate: &ServerCertificate,
    ports: &[u16],
    configs: Vec<(&str, String)>,
    command: &str,
) -> ContainerRequest<GenericImage> {
    let image = ports.iter().fold(
        GenericImage::new("redis", REDIS_IMAGE_TAG),
        |image, port| image.with_exposed_port(port.tcp()),
    );
    let mut request = image
        .with_wait_for(WaitFor::message_on_stdout("Ready to accept connections"))
        .with_cmd(["sh", "-c", command])
        .with_labels(container_labels())
        .with_copy_to("/tls/ca.crt", ca.pem.clone().into_bytes())
        .with_copy_to("/tls/tls.crt", certificate.certificate.pem().into_bytes())
        .with_copy_to("/tls/tls.key", certificate.key.serialize_pem().into_bytes());
    for port in ports {
        request = request.with_mapped_port(*port, port.tcp());
    }
    for (path, config) in configs {
        request = request.with_copy_to(path, config.into_bytes());
    }
    request
}

/// A master, a replica and a Sentinel in one container.
///
/// Each listens on the same port inside the container and on the host, so the loopback
/// address that Sentinel hands out reaches the same node from both sides.
struct TlsSentinel {
    container: ContainerAsync<GenericImage>,
    master_port: u16,
    replica_port: u16,
    sentinel_port: u16,
}

impl TlsSentinel {
    async fn start(
        ca: &TestCa,
        certificate: &ServerCertificate,
        announced_host: &str,
    ) -> TestResult<Self> {
        let ([master_port, replica_port, sentinel_port], container) =
            start_with_stable_ports(|ports| Self::request(ca, certificate, announced_host, ports))
                .await?;
        Ok(Self {
            container,
            master_port,
            replica_port,
            sentinel_port,
        })
    }

    fn request(
        ca: &TestCa,
        certificate: &ServerCertificate,
        announced_host: &str,
        [master_port, replica_port, sentinel_port]: [u16; 3],
    ) -> ContainerRequest<GenericImage> {
        let node = |port: u16| {
            format!(
                "{TLS_OPTIONS}tls-port {port}\nsave \"\"\nreplica-announce-ip {announced_host}\n"
            )
        };
        let replica = format!(
            "{}replicaof {announced_host} {master_port}\n",
            node(replica_port)
        );
        let sentinel = format!(
            "{TLS_OPTIONS}tls-port {sentinel_port}\ndir /tmp\n\
             sentinel resolve-hostnames yes\nsentinel announce-hostnames yes\n\
             sentinel monitor {MASTER_NAME} {announced_host} {master_port} 1\n\
             sentinel down-after-milliseconds {MASTER_NAME} 5000\n\
             sentinel failover-timeout {MASTER_NAME} 60000\n"
        );
        redis_tls_request(
            ca,
            certificate,
            &[master_port, replica_port, sentinel_port],
            vec![
                ("/conf/master.conf", node(master_port)),
                ("/conf/replica.conf", replica),
                ("/conf/sentinel.conf", sentinel),
            ],
            "redis-server /conf/master.conf & redis-server /conf/replica.conf & \
             exec redis-sentinel /conf/sentinel.conf",
        )
    }

    fn url(&self, host: &str) -> String {
        format!(
            "rediss+sentinel://{host}:{}/{MASTER_NAME}",
            self.sentinel_port
        )
    }

    async fn redis_cli(&self, port: u16, arguments: &[&str]) -> TestResult<String> {
        let port = port.to_string();
        let command = ["redis-cli", "--tls", "--cacert", "/tls/ca.crt", "-p", &port]
            .into_iter()
            .chain(arguments.iter().copied());
        let mut result = self.container.exec(ExecCommand::new(command)).await?;
        Ok(String::from_utf8(result.stdout_to_vec().await?)?)
    }

    async fn poll_sentinel(
        &self,
        arguments: &[&str],
        expected: impl Fn(&str) -> bool,
    ) -> TestResult {
        let deadline = Instant::now() + FAILOVER_TIMEOUT;
        loop {
            let reply = self.redis_cli(self.sentinel_port, arguments).await?;
            if expected(&reply) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!("Sentinel still answers {reply:?} to {arguments:?}").into());
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    /// Waits for the `SENTINEL MASTER` view, because the client reads `SENTINEL MASTERS`.
    /// Sentinel answers `get-master-addr-by-name` with the new address before it updates that view:
    /// <https://github.com/redis/redis/blob/8.12.2/src/sentinel.c>.
    async fn fail_over(&self) -> TestResult {
        self.poll_sentinel(&["sentinel", "failover", MASTER_NAME], |reply| {
            reply.trim() == "OK"
        })
        .await?;
        let replica_port = self.replica_port.to_string();
        self.poll_sentinel(&["sentinel", "master", MASTER_NAME], |reply| {
            reply.lines().any(|line| line.trim() == replica_port)
        })
        .await?;
        self.redis_cli(self.master_port, &["shutdown", "nosave"])
            .await?;
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn direct_tls_verifies_the_ca_and_the_host_name() -> TestResult {
    let ca = TestCa::new("server CA")?;
    let certificate = ca.issue("localhost")?;
    let ([port], _container) = start_with_stable_ports(|[port]| {
        redis_tls_request(
            &ca,
            &certificate,
            &[port],
            vec![(
                "/conf/redis.conf",
                format!("{TLS_OPTIONS}tls-port {port}\n"),
            )],
            "exec redis-server /conf/redis.conf",
        )
    })
    .await?;
    let url = format!("rediss://localhost:{port}/");

    let store = connect(&url, &ca).await?;
    assert_enforces_quota(&store, "rl:test:tls:direct").await?;

    assert_certificate_refused(&url, &TestCa::new("other CA")?, "UnknownIssuer").await;
    let by_address = format!("rediss://127.0.0.1:{port}/");
    assert_certificate_refused(&by_address, &ca, "not valid for name").await;
    let without_ca_file = RedisRateLimitStore::connect(&url)
        .await
        .expect_err("the bundled roots do not contain the test CA");
    assert!(without_ca_file.to_string().contains("UnknownIssuer"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn sentinel_tls_covers_the_master_before_and_after_a_failover() -> TestResult {
    let ca = TestCa::new("server CA")?;
    let topology = TlsSentinel::start(&ca, &ca.issue("127.0.0.1")?, "127.0.0.1").await?;
    let url = topology.url("127.0.0.1");
    assert_certificate_refused(&url, &TestCa::new("other CA")?, "UnknownIssuer").await;

    let store = connect(&url, &ca).await?;
    assert_enforces_quota(&store, "rl:test:tls:before").await?;

    topology.fail_over().await?;
    let _dead_master = store
        .check_and_consume(
            "rl:test:tls:probe",
            Quota::new(1, Duration::from_secs(60), 0)?,
        )
        .await;
    assert_enforces_quota(&store, "rl:test:tls:after").await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn sentinel_master_certificate_must_name_the_announced_address() -> TestResult {
    let ca = TestCa::new("server CA")?;
    let certificate = ca.issue("localhost")?;

    let by_address = TlsSentinel::start(&ca, &certificate, "127.0.0.1").await?;
    assert_certificate_refused(&by_address.url("localhost"), &ca, "not valid for name").await;

    let by_name = TlsSentinel::start(&ca, &certificate, "localhost").await?;
    let store = connect(&by_name.url("localhost"), &ca).await?;
    assert_enforces_quota(&store, "rl:test:tls:announced-name").await
}
