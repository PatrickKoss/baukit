#![cfg(test)]

use std::{
    collections::HashSet,
    fs,
    io::{self, Write as _},
    net::Ipv4Addr,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use baukit_config::{
    BaukitConfig, ConfigLoader, DatabaseConfig, DatabaseCredentials, Environment, PollOutcome,
    SecretReloader,
};
use baukit_jobs::{JobWakeup, spawn_enqueue_listener};
use baukit_ops::{connect_options, connect_pool_lazy, connect_with_backoff, refresh_credentials};
use baukit_runtime::{RestartPolicy, ShutdownToken, TaskSupervisor};
use baukit_test::{PostgresTestContainer, PostgresTestOptions};
use metrics_exporter_prometheus::PrometheusBuilder;
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, date_time_ymd};
use rustls::{
    RootCertStore, ServerConfig,
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _},
    server::WebPkiClientVerifier,
};
use sqlx::{
    AssertSqlSafe, ConnectOptions as _, Connection as _, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tempfile::{NamedTempFile, TempDir};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::{sleep, timeout},
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

const URL: &str = "DB_APP__DATABASE__URL";
const METHOD: &str = "DB_APP__DATABASE__CREDENTIALS__METHOD";
const USERNAME: &str = "DB_APP__DATABASE__CREDENTIALS__USERNAME";
const PASSWORD: &str = "DB_APP__DATABASE__CREDENTIALS__PASSWORD";
const CERT: &str = "DB_APP__DATABASE__CREDENTIALS__CERT";
const KEY: &str = "DB_APP__DATABASE__CREDENTIALS__KEY";

const ROLE: &str = "app";
const OLD_PASSWORD: &str = "p@ss:/?#%[1] 'x'&";
const NEW_PASSWORD: &str = "p@ss:/?#%[2] 'y'&";
const SERVER_NAMES: [&str; 2] = ["localhost", "127.0.0.1"];
const STEP_LIMIT: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const SETTLE_TIME: Duration = Duration::from_secs(7);

type Files<'a> = &'a [(&'static str, &'a str)];

struct TestCa {
    issuer: Issuer<'static, KeyPair>,
    file: NamedTempFile,
    pem: String,
}

struct Identity {
    cert: String,
    key: String,
}

impl TestCa {
    fn new() -> Self {
        let key = KeyPair::generate().expect("CA key");
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params
            .distinguished_name
            .push(DnType::CommonName, "database test CA");
        let pem = params.self_signed(&key).expect("CA certificate").pem();
        let mut file = NamedTempFile::new().expect("CA file");
        file.write_all(pem.as_bytes()).expect("write CA");
        Self {
            issuer: Issuer::new(params, key),
            file,
            pem,
        }
    }

    fn issue(&self, common_name: &str, names: &[&str]) -> Identity {
        let key = KeyPair::generate().expect("key");
        let names = names
            .iter()
            .map(|&name| name.to_owned())
            .collect::<Vec<_>>();
        let mut params = CertificateParams::new(names).expect("names");
        params.not_before = date_time_ymd(2025, 1, 1);
        params.not_after = date_time_ymd(2095, 1, 1);
        params
            .distinguished_name
            .push(DnType::CommonName, common_name);
        let cert = params.signed_by(&key, &self.issuer).expect("certificate");
        Identity {
            cert: cert.pem(),
            key: key.serialize_pem(),
        }
    }
}

/// The configuration of one process, read from a directory of secret files.
struct Process {
    directory: TempDir,
    database: DatabaseConfig,
    reloader: SecretReloader,
}

impl Process {
    fn load(files: Files<'_>) -> Self {
        let directory = TempDir::new().expect("secrets directory");
        write_files(directory.path(), files);
        let (config, reloader): (BaukitConfig<()>, _) =
            ConfigLoader::new("db-app", Environment::Local)
                .expect("loader")
                .without_local_file()
                .without_dotenv()
                .secrets_dir(directory.path())
                .load_reloadable()
                .expect("valid config");
        let database = DatabaseConfig {
            max_connections: 4,
            min_connections: 0,
            max_lifetime: Duration::from_secs(1),
            acquire_timeout: Duration::from_secs(5),
            ..config.database.expect("database section")
        };
        Self {
            directory,
            database,
            reloader,
        }
    }

    fn rotate(&self, files: Files<'_>) {
        write_files(self.directory.path(), files);
        assert!(matches!(self.reloader.poll(), PollOutcome::Changed(_)));
    }
}

fn write_files(directory: &Path, files: Files<'_>) {
    for (name, value) in files {
        fs::write(directory.join(name), value).expect("write secret");
    }
}

fn certificate_files<'a>(
    url: &'a str,
    cert: &'a str,
    key: &'a str,
) -> [(&'static str, &'a str); 5] {
    [
        (URL, url),
        (METHOD, "client_certificate"),
        (USERNAME, ROLE),
        (CERT, cert),
        (KEY, key),
    ]
}

fn spawn_refresh(pool: &PgPool, database: &DatabaseConfig) -> (JoinHandle<()>, ShutdownToken) {
    let shutdown = ShutdownToken::new(STEP_LIMIT);
    let (pool, database, token) = (pool.clone(), database.clone(), shutdown.child_token());
    let task = tokio::spawn(async move { refresh_credentials(&pool, &database, &token).await });
    (task, shutdown)
}

/// Repeats `check` until it returns a value.
async fn eventually<T>(what: &str, mut check: impl AsyncFnMut() -> Option<T>) -> T {
    let wait = async {
        loop {
            if let Some(value) = check().await {
                return value;
            }
            sleep(POLL_INTERVAL).await;
        }
    };
    timeout(STEP_LIMIT, wait)
        .await
        .unwrap_or_else(|_| panic!("timed out: {what}"))
}

/// Speaks just enough of the PostgreSQL protocol to accept a TLS login, and returns the client
/// certificate of each connection.
struct TlsLoginServer {
    listener: TcpListener,
    acceptor: TlsAcceptor,
    url: String,
}

impl TlsLoginServer {
    async fn start(ca: &TestCa) -> Self {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from_pem_slice(ca.pem.as_bytes()).expect("CA"))
            .expect("trusted CA");
        let verifier =
            WebPkiClientVerifier::builder_with_provider(roots.into(), Arc::clone(&provider))
                .build()
                .expect("client verifier");
        let server = ca.issue("server", &SERVER_NAMES);
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(server.cert.as_bytes()).expect("cert")],
                PrivateKeyDer::from_pem_slice(server.key.as_bytes()).expect("key"),
            )
            .expect("server config");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind");
        let port = listener.local_addr().expect("address").port();
        Self {
            listener,
            acceptor: TlsAcceptor::from(Arc::new(config)),
            url: format!(
                "postgres://127.0.0.1:{port}/app?sslmode=verify-full&sslrootcert={}",
                ca.file.path().display()
            ),
        }
    }

    async fn handshake(&self) -> io::Result<TlsStream<TcpStream>> {
        let (mut tcp, _) = self.listener.accept().await?;
        let mut ssl_request = [0; 8];
        tcp.read_exact(&mut ssl_request).await?;
        tcp.write_all(b"S").await?;
        self.acceptor.accept(tcp).await
    }

    async fn accept(&self) -> CertificateDer<'static> {
        let mut tls = self.handshake().await.expect("TLS handshake");
        let length = tls.read_u32().await.expect("startup length");
        let mut startup = vec![0; usize::try_from(length).expect("length") - 4];
        tls.read_exact(&mut startup).await.expect("startup");
        tls.write_all(b"R\0\0\0\x08\0\0\0\0Z\0\0\0\x05I")
            .await
            .expect("login accepted");
        tls.flush().await.expect("flush");
        let (_, session) = tls.get_ref();
        session.peer_certificates().expect("client certificate")[0]
            .clone()
            .into_owned()
    }

    /// Opens a connection the way `pool` does and returns the certificate it logged in with.
    async fn login(&self, pool: &PgPool) -> CertificateDer<'static> {
        let options = pool.connect_options();
        let (certificate, connection) = tokio::join!(self.accept(), options.connect());
        connection.expect("login");
        certificate
    }
}

fn der(identity: &Identity) -> CertificateDer<'static> {
    CertificateDer::from_pem_slice(identity.cert.as_bytes()).expect("certificate")
}

#[tokio::test]
async fn new_connections_follow_the_certificate_and_a_foreign_key_keeps_the_old_pair() {
    let ca = TestCa::new();
    let server = TlsLoginServer::start(&ca).await;
    let [first, second, third] = [(); 3].map(|()| ca.issue(ROLE, &[]));
    let process = Process::load(&certificate_files(&server.url, &first.cert, &first.key));
    let pool = connect_pool_lazy(&process.database).expect("pool");
    let (refresh, _shutdown) = spawn_refresh(&pool, &process.database);
    assert_eq!(server.login(&pool).await, der(&first));

    process.rotate(&[(CERT, &second.cert), (KEY, &second.key)]);
    eventually("login with the second certificate", async || {
        (server.login(&pool).await == der(&second)).then_some(())
    })
    .await;

    process.rotate(&[(CERT, &third.cert)]);
    let error = connect_options(&process.database).expect_err("key of another certificate");
    assert!(matches!(error, sqlx::Error::Configuration(_)), "{error}");
    sleep(SETTLE_TIME).await;
    assert_eq!(server.login(&pool).await, der(&second));

    process.rotate(&[(KEY, &third.key)]);
    eventually("login with the third certificate", async || {
        (server.login(&pool).await == der(&third)).then_some(())
    })
    .await;

    pool.close().await;
    timeout(STEP_LIMIT, refresh)
        .await
        .expect("the refresh ends with the pool")
        .expect("no panic");
}

#[tokio::test]
async fn after_a_rotation_a_server_with_a_foreign_certificate_gets_no_login() {
    let ca = TestCa::new();
    let server = TlsLoginServer::start(&ca).await;
    let [first, second] = [(); 2].map(|()| ca.issue(ROLE, &[]));
    let process = Process::load(&certificate_files(&server.url, &first.cert, &first.key));
    let pool = connect_pool_lazy(&process.database).expect("pool");
    assert_eq!(server.login(&pool).await, der(&first));

    fs::write(ca.file.path(), TestCa::new().pem).expect("CA of another server");
    process.rotate(&[(CERT, &second.cert), (KEY, &second.key)]);
    let options = connect_options(&process.database).expect("options");
    let login = tokio::spawn(async move { options.connect().await });
    assert!(server.handshake().await.is_err(), "the client trusted it");
    let error = login.await.expect("no panic").expect_err("no login");
    assert!(
        error.to_string().contains("invalid peer certificate"),
        "{error}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_supervised_refresh_reports_its_heartbeat_and_ends_on_shutdown() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let process = Process::load(&[(URL, "postgres://app@db.invalid/app")]);
    let pool = connect_pool_lazy(&process.database).expect("pool");
    let shutdown = ShutdownToken::new(STEP_LIMIT);
    let mut tasks = TaskSupervisor::new(shutdown.clone());
    let (task_pool, database, token) = (
        pool.clone(),
        process.database.clone(),
        shutdown.child_token(),
    );
    tasks.spawn(
        "database-credentials",
        RestartPolicy::FailProcess,
        move || {
            let (pool, database, shutdown) = (task_pool.clone(), database.clone(), token.clone());
            async move { refresh_credentials(&pool, &database, &shutdown).await }
        },
    );
    sleep(SETTLE_TIME).await;
    let rendered = handle.render();
    assert!(
        rendered.contains(
            "background_loop_last_success_timestamp_seconds{loop=\"database_credentials\"}"
        ),
        "{rendered}"
    );
    assert!(!shutdown.is_cancelled());

    shutdown.trigger();
    tasks
        .join()
        .await
        .expect("the loop ends before the deadline");
    assert!(!pool.is_closed());
}

#[test]
fn a_certificate_login_reports_the_certificate_lifetime() {
    let identity = TestCa::new().issue(ROLE, &[]);
    let files = certificate_files("postgres://db/app", &identity.cert, &identity.key);
    let process = Process::load(&files);
    let recorder = PrometheusBuilder::new().build_recorder();
    metrics::with_local_recorder(&recorder, || connect_options(&process.database))
        .expect("options");
    let rendered = recorder.handle().render();
    for line in [
        "credential_issued_timestamp_seconds{credential=\"DATABASE_CLIENT_CERTIFICATE\"} 1735689600",
        "credential_expiry_timestamp_seconds{credential=\"DATABASE_CLIENT_CERTIFICATE\"} 3944678400",
    ] {
        assert!(rendered.contains(line), "{rendered}");
    }
}

#[test]
fn credentials_of_separate_loads_are_refused() {
    let files = [
        (URL, "postgres://db/app"),
        (METHOD, "password"),
        (USERNAME, ROLE),
        (PASSWORD, OLD_PASSWORD),
    ];
    let mut database = Process::load(&files).database;
    database.credentials = Process::load(&files).database.credentials;
    let error = connect_options(&database).expect_err("two sources");
    assert!(matches!(error, sqlx::Error::Configuration(_)), "{error}");
}

/// A PostgreSQL server with TLS on its own container, with one login role.
struct Server {
    container: PostgresTestContainer,
    admin: PgPool,
    ca: TestCa,
}

impl Server {
    async fn start() -> Self {
        let container = PostgresTestOptions::new()
            .with_own_container()
            .start()
            .await
            .expect("start PostgreSQL");
        let admin = PgPoolOptions::new()
            .max_connections(2)
            .connect(container.connection_url())
            .await
            .expect("admin connection");
        let ca = TestCa::new();
        let server = Self {
            container,
            admin,
            ca,
        };
        let identity = server.ca.issue("server", &SERVER_NAMES);
        server.write_file("tls.crt", &identity.cert).await;
        server.write_file("tls.key", &identity.key).await;
        server.write_file("clients.crt", &server.ca.pem).await;
        for statement in [
            "ALTER SYSTEM SET ssl_cert_file = 'tls.crt'",
            "ALTER SYSTEM SET ssl_key_file = 'tls.key'",
            "ALTER SYSTEM SET ssl_ca_file = 'clients.crt'",
            "ALTER SYSTEM SET ssl = 'on'",
            "SELECT pg_reload_conf()",
        ] {
            server.execute(statement).await;
        }
        server.set_password(OLD_PASSWORD).await;
        server
    }

    async fn execute(&self, statement: &str) {
        sqlx::raw_sql(AssertSqlSafe(statement.to_owned()))
            .execute(&self.admin)
            .await
            .unwrap_or_else(|error| panic!("{statement}: {error}"));
    }

    /// `COPY ... TO PROGRAM` runs in the data directory as the server's user.
    async fn write_file(&self, name: &str, contents: &str) {
        self.execute(&format!(
            "COPY (SELECT unnest(string_to_array('{}', E'\\n'))) TO PROGRAM \
             'cat > {name}.new && chmod 600 {name}.new && mv {name}.new {name}'",
            contents.trim_end()
        ))
        .await;
    }

    async fn set_password(&self, password: &str) {
        let password = password.replace('\'', "''");
        self.execute(&format!(
            "DO $$ BEGIN IF to_regrole('{ROLE}') IS NULL THEN CREATE ROLE {ROLE} LOGIN; END IF; END $$; \
             ALTER ROLE {ROLE} PASSWORD '{password}'"
        ))
        .await;
    }

    async fn require_certificate(&self) {
        self.execute(&format!(
            "COPY (SELECT 'hostssl all {ROLE} all cert') TO PROGRAM \
             'cat - pg_hba.conf > hba.new && cat hba.new > pg_hba.conf'"
        ))
        .await;
        self.execute("SELECT pg_reload_conf()").await;
    }

    async fn trust_only(&self, ca: &TestCa) {
        self.write_file("clients.crt", &ca.pem).await;
        self.execute("SELECT pg_reload_conf()").await;
    }

    fn url(&self, userinfo: &str) -> String {
        let options = self
            .container
            .connection_url()
            .parse::<PgConnectOptions>()
            .expect("container URL");
        format!(
            "postgres://{userinfo}{}:{}/{}?sslmode=verify-full&sslrootcert={}",
            options.get_host(),
            options.get_port(),
            options.get_database().expect("database"),
            self.ca.file.path().display()
        )
    }

    async fn wait_until_login(&self, database: &DatabaseConfig, accepted: bool) {
        let options = connect_options(database).expect("options");
        eventually(
            &format!("login accepted: {accepted}"),
            async || match options.connect().await {
                Ok(connection) => {
                    connection.close().await.expect("close");
                    accepted.then_some(())
                }
                Err(_) => (!accepted).then_some(()),
            },
        )
        .await;
    }
}

async fn backend_pid(connection: impl sqlx::PgExecutor<'_>) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(connection)
        .await
}

type QueryLog = Arc<Mutex<Vec<Result<i32, String>>>>;

/// Queries the pool without a break and logs the server process that answered.
fn spawn_queries(pool: PgPool) -> (QueryLog, JoinHandle<()>) {
    let log = QueryLog::default();
    let results = Arc::clone(&log);
    let task = tokio::spawn(async move {
        loop {
            let result = backend_pid(&pool).await.map_err(|error| error.to_string());
            results
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(result);
            sleep(Duration::from_millis(10)).await;
        }
    });
    (log, task)
}

fn take(log: &QueryLog) -> Vec<Result<i32, String>> {
    std::mem::take(&mut log.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Rotates the login while queries run. `revoke` makes the server refuse the old one, and only
/// then do the files get the new one.
async fn assert_pool_follows_rotation(
    server: &Server,
    old: Files<'_>,
    new: Files<'_>,
    revoke: impl AsyncFnOnce(),
) {
    let process = Process::load(old);
    server.wait_until_login(&process.database, true).await;
    let pool = connect_with_backoff(&process.database, STEP_LIMIT)
        .await
        .expect("pool");
    let (refresh, _shutdown) = spawn_refresh(&pool, &process.database);
    let mut held = pool.acquire().await.expect("held session");
    let held_pid = backend_pid(&mut *held).await.expect("held session");
    let (log, queries) = spawn_queries(pool.clone());

    revoke().await;
    server.wait_until_login(&process.database, false).await;
    let mut old_sessions = HashSet::from([held_pid]);
    eventually("the pool is refused with the old login", async || {
        let results = take(&log);
        old_sessions.extend(results.iter().flatten());
        results.iter().any(Result::is_err).then_some(())
    })
    .await;

    process.rotate(new);
    eventually("a query runs on a new session", async || {
        take(&log)
            .iter()
            .flatten()
            .any(|pid| !old_sessions.contains(pid))
            .then_some(())
    })
    .await;
    take(&log);
    sleep(SETTLE_TIME).await;
    let settled = take(&log);
    assert!(!settled.is_empty());
    assert!(settled.iter().all(Result::is_ok), "{settled:?}");
    assert_eq!(
        backend_pid(&mut *held).await.expect("open session"),
        held_pid
    );

    queries.abort();
    drop(held);
    pool.close().await;
    timeout(STEP_LIMIT, refresh)
        .await
        .expect("the refresh ends with the pool")
        .expect("no panic");
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn pool_follows_a_rotated_url() {
    let server = Server::start().await;
    server.set_password("first").await;
    assert_pool_follows_rotation(
        &server,
        &[(URL, &server.url("app:first@"))],
        &[(URL, &server.url("app:second@"))],
        async || server.set_password("second").await,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn pool_follows_a_rotated_password() {
    let server = Server::start().await;
    assert_pool_follows_rotation(
        &server,
        &password_files(&server.url("")),
        &[(PASSWORD, NEW_PASSWORD)],
        async || server.set_password(NEW_PASSWORD).await,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn pool_follows_a_rotated_client_certificate() {
    let server = Server::start().await;
    server.require_certificate().await;
    let new_ca = TestCa::new();
    let old = server.ca.issue(ROLE, &[]);
    let new = new_ca.issue(ROLE, &[]);
    assert_pool_follows_rotation(
        &server,
        &certificate_files(&server.url(""), &old.cert, &old.key),
        &[(CERT, &new.cert), (KEY, &new.key)],
        async || server.trust_only(&new_ca).await,
    )
    .await;
}

fn password_files(url: &str) -> [(&'static str, &str); 4] {
    [
        (URL, url),
        (METHOD, "password"),
        (USERNAME, ROLE),
        (PASSWORD, OLD_PASSWORD),
    ]
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn job_listener_reconnects_with_the_rotated_password() {
    let server = Server::start().await;
    let process = Process::load(&password_files(&server.url("")));
    assert!(matches!(
        process.database.credentials,
        DatabaseCredentials::Password { .. }
    ));
    server.wait_until_login(&process.database, true).await;
    let listener_database = process.database.listener_config();
    let pool = connect_pool_lazy(&listener_database).expect("pool");
    let (refresh, shutdown) = spawn_refresh(&pool, &listener_database);
    let listener = spawn_enqueue_listener(pool.clone(), JobWakeup::new(), shutdown.clone());
    let listening = async || {
        sqlx::query_scalar::<_, i32>(
            "SELECT pid FROM pg_stat_activity WHERE usename = $1 AND query LIKE 'LISTEN%'",
        )
        .bind(ROLE)
        .fetch_optional(&server.admin)
        .await
        .expect("sessions")
    };
    let first = eventually("the listener listens", listening).await;

    server.set_password(NEW_PASSWORD).await;
    server.wait_until_login(&process.database, false).await;
    server
        .execute(&format!("SELECT pg_terminate_backend({first})"))
        .await;
    sleep(SETTLE_TIME).await;
    assert_eq!(listening().await, None, "the old password still works");

    process.rotate(&[(PASSWORD, NEW_PASSWORD)]);
    let second = eventually("the listener reconnects", listening).await;
    assert_ne!(first, second);

    shutdown.trigger();
    listener.await.expect("listener ends");
    pool.close().await;
    timeout(STEP_LIMIT, refresh)
        .await
        .expect("the refresh ends with the pool")
        .expect("no panic");
}
