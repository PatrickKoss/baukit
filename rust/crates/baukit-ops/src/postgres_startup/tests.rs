use std::{
    borrow::Cow,
    error::Error as StdError,
    fmt, io,
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

use baukit_config::{DatabaseConfig, LiveSecret, Secret};
use baukit_telemetry::testing::TraceCapture;
use baukit_test::{PostgresTestOptions, start_postgres};
use tokio::{
    io::copy_bidirectional,
    net::{TcpSocket, TcpStream},
    task::JoinHandle,
    time::Instant,
};

use super::*;

const LATE_START: Duration = Duration::from_secs(5);
const TEST_BUDGET: Duration = Duration::from_secs(60);
const SHORT_BUDGET: Duration = Duration::from_secs(2);
const INVALID_PASSWORD: &str = "28P01";

#[derive(Debug)]
struct FakeDatabaseError(&'static str);

impl fmt::Display for FakeDatabaseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "database error {}", self.0)
    }
}

impl StdError for FakeDatabaseError {}

impl sqlx::error::DatabaseError for FakeDatabaseError {
    fn message(&self) -> &str {
        self.0
    }

    fn code(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(self.0))
    }

    fn as_error(&self) -> &(dyn StdError + Send + Sync + 'static) {
        self
    }

    fn as_error_mut(&mut self) -> &mut (dyn StdError + Send + Sync + 'static) {
        self
    }

    fn into_error(self: Box<Self>) -> Box<dyn StdError + Send + Sync + 'static> {
        self
    }

    fn kind(&self) -> sqlx::error::ErrorKind {
        sqlx::error::ErrorKind::Other
    }
}

fn database_error(code: &'static str) -> sqlx::Error {
    sqlx::Error::Database(Box::new(FakeDatabaseError(code)))
}

fn config(url: &str) -> DatabaseConfig {
    DatabaseConfig {
        url: LiveSecret::fixed(Secret::new(url.to_owned())),
        max_connections: 2,
        min_connections: 1,
        acquire_timeout: Duration::from_secs(1),
        ..DatabaseConfig::default()
    }
}

#[test]
fn transient_errors_are_retried() {
    for error in [
        sqlx::Error::Io(io::Error::from(io::ErrorKind::ConnectionRefused)),
        sqlx::Error::Io(io::Error::other("failed to lookup address information")),
        sqlx::Error::Io(io::Error::from(io::ErrorKind::TimedOut)),
        sqlx::Error::PoolTimedOut,
        database_error("57P03"),
        database_error("57P01"),
        database_error("53300"),
    ] {
        assert!(is_transient_connect_error(&error), "{error}");
    }
}

#[test]
fn auth_and_configuration_errors_fail_fast() {
    for error in [
        database_error(INVALID_PASSWORD),
        database_error("28000"),
        database_error("3D000"),
        sqlx::Error::Configuration("bad url".into()),
        sqlx::Error::Tls("bad certificate".into()),
        sqlx::Error::PoolClosed,
    ] {
        assert!(!is_transient_connect_error(&error), "{error}");
    }
}

#[tokio::test]
async fn invalid_url_fails_without_retrying() {
    let started = Instant::now();
    let error = connect_with_backoff(&config("not a url"), TEST_BUDGET)
        .await
        .expect_err("invalid URL");
    assert!(matches!(
        error,
        StartupError::Permanent(sqlx::Error::Configuration(_))
    ));
    assert!(started.elapsed() < SHORT_BUDGET);

    let error = connect_for_migrations(&config("not a url"), TEST_BUDGET)
        .await
        .expect_err("invalid URL");
    assert!(matches!(
        error,
        StartupError::Permanent(sqlx::Error::Configuration(_))
    ));
}

#[tokio::test]
async fn unreachable_server_exhausts_the_budget() {
    let reserved = ReservedPort::new();
    let port = reserved.port();
    let error = connect_with_backoff(&config(&local_url(port, "postgres")), SHORT_BUDGET)
        .await
        .expect_err("nothing listens");
    assert!(error.is_budget_exhausted(), "{error}");
}

#[test]
fn migration_options_drop_request_sized_timeouts() {
    let options = migration_connect_options(&config("postgres://localhost/app")).expect("valid");
    let rendered = options.get_options().expect("startup options set");
    assert!(rendered.contains("lock_timeout=5000ms"), "{rendered}");
    assert!(rendered.contains("statement_timeout=0"), "{rendered}");
    assert!(
        rendered.contains("idle_in_transaction_session_timeout=0"),
        "{rendered}"
    );
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn pool_connects_when_postgres_starts_after_the_connect_began() {
    let logs = TraceCapture::install();
    let reserved = ReservedPort::new();
    let port = reserved.port();
    let started = Instant::now();
    let url = local_url(port, "postgres");
    let connect =
        tokio::spawn(async move { connect_with_backoff(&config(&url), TEST_BUDGET).await });

    let container = start_postgres().await.expect("start PostgreSQL");
    tokio::time::sleep(LATE_START.saturating_sub(started.elapsed())).await;
    let _proxy = forward(reserved, container.connection_url());

    let pool = connect
        .await
        .expect("join")
        .expect("connect after late start");
    let value: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&pool)
        .await
        .expect("query");
    assert_eq!(value, 1);
    assert!(started.elapsed() >= LATE_START);
    assert_logs_the_recovery(&logs);
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn migration_pool_connects_when_postgres_starts_late() {
    let logs = TraceCapture::install();
    let reserved = ReservedPort::new();
    let port = reserved.port();
    let url = local_url(port, "postgres");
    let connect =
        tokio::spawn(async move { connect_for_migrations(&config(&url), TEST_BUDGET).await });

    let container = start_postgres().await.expect("start PostgreSQL");
    tokio::time::sleep(LATE_START).await;
    let _proxy = forward(reserved, container.connection_url());

    let pool = connect
        .await
        .expect("join")
        .expect("connect after late start");
    let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
        .fetch_one(&pool)
        .await
        .expect("show");
    assert_eq!(timeout, "0");
    assert_eq!(pool.options().get_max_connections(), 1);
    assert_logs_the_recovery(&logs);
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn wrong_password_fails_without_waiting_for_the_budget() {
    let container = start_postgres().await.expect("start PostgreSQL");
    let url = with_password(container.connection_url(), "wrong");
    let started = Instant::now();
    let error = connect_with_backoff(&config(&url), TEST_BUDGET)
        .await
        .expect_err("bad password");
    let StartupError::Permanent(sqlx::Error::Database(database)) = &error else {
        panic!("expected a permanent database error, got {error}");
    };
    assert_eq!(database.code().as_deref(), Some(INVALID_PASSWORD));
    assert!(started.elapsed() < SHORT_BUDGET);
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn either_login_migrates_what_the_other_one_created() {
    let container = PostgresTestOptions::new()
        .with_own_container()
        .start()
        .await
        .expect("start a PostgreSQL of its own, because its roles would outlive the test");
    let admin = PgPool::connect(container.connection_url())
        .await
        .expect("connect as superuser");
    for statement in [
        r#"CREATE ROLE "shop Main""#,
        r#"CREATE ROLE shop_owner_a LOGIN PASSWORD 'a' IN ROLE "shop Main""#,
        r#"CREATE ROLE shop_owner_b LOGIN PASSWORD 'b' IN ROLE "shop Main""#,
        "CREATE ROLE stranger LOGIN PASSWORD 's'",
        r#"CREATE DATABASE shop OWNER "shop Main""#,
        "ALTER DATABASE shop SET statement_timeout = '29s'",
        "ALTER DATABASE shop SET idle_in_transaction_session_timeout = '60s'",
    ] {
        sqlx::query(statement).execute(&admin).await.expect("setup");
    }
    let server = target_address(container.connection_url());
    let login =
        |user: &str, password: &str| config(&format!("postgres://{user}:{password}@{server}/shop"));

    let first = connect_for_migrations(&login("shop_owner_a", "a"), TEST_BUDGET)
        .await
        .expect("first login");
    sqlx::query("CREATE TABLE orders (id bigint PRIMARY KEY)")
        .execute(&first)
        .await
        .expect("create as the first login");
    for setting in ["statement_timeout", "idle_in_transaction_session_timeout"] {
        let value: String = sqlx::query_scalar("SELECT current_setting($1)")
            .bind(setting)
            .fetch_one(&first)
            .await
            .expect("read setting");
        assert_eq!(value, "0", "{setting}");
    }
    first.close().await;

    let second = connect_for_migrations(&login("shop_owner_b", "b"), TEST_BUDGET)
        .await
        .expect("second login");
    sqlx::query("ALTER TABLE orders ADD COLUMN note text")
        .execute(&second)
        .await
        .expect("alter as the second login");

    let runtime = connect_with_backoff(&login("shop_owner_a", "a"), TEST_BUDGET)
        .await
        .expect("runtime pool");
    sqlx::query("INSERT INTO orders (id, note) VALUES (1, 'x')")
        .execute(&runtime)
        .await
        .expect("write as the first login");

    let stranger = connect_for_migrations(&login("stranger", "s"), TEST_BUDGET)
        .await
        .expect("a login outside the owner role");
    let denied = sqlx::query("ALTER TABLE orders DROP COLUMN note")
        .execute(&stranger)
        .await
        .expect_err("not a member of the owner");
    assert_eq!(
        denied
            .as_database_error()
            .and_then(sqlx::error::DatabaseError::code)
            .as_deref(),
        Some("42501")
    );
}

fn assert_logs_the_recovery(logs: &TraceCapture) {
    let line = logs
        .log_line("connected after retries")
        .expect("a line that ends the retries");
    assert_eq!(line["dependency"], DEPENDENCY, "{line}");
    assert!(line["attempts"].as_u64() > Some(1), "{line}");
    assert!(line["elapsed_s"].as_f64() > Some(0.0), "{line}");
}

struct ReservedPort(TcpSocket);

impl ReservedPort {
    fn new() -> Self {
        let socket = TcpSocket::new_v4().expect("socket");
        socket
            .bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .expect("bind");
        Self(socket)
    }

    fn port(&self) -> u16 {
        self.0.local_addr().expect("address").port()
    }
}

fn local_url(port: u16, database: &str) -> String {
    format!("postgres://postgres:postgres@127.0.0.1:{port}/{database}")
}

fn with_password(url: &str, password: &str) -> String {
    let (scheme, rest) = url.split_once("://").expect("scheme");
    let (userinfo, host) = rest.split_once('@').expect("userinfo");
    let user = userinfo.split(':').next().expect("user");
    format!("{scheme}://{user}:{password}@{host}")
}

fn target_address(url: &str) -> String {
    let after_at = url.rsplit_once('@').map_or(url, |(_, host)| host);
    after_at
        .split('/')
        .next()
        .expect("host and port")
        .to_owned()
}

struct Proxy(JoinHandle<()>);

impl Drop for Proxy {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn forward(reserved: ReservedPort, url: &str) -> Proxy {
    let listener = reserved.0.listen(1024).expect("listen");
    let target = target_address(url);
    Proxy(tokio::spawn(async move {
        while let Ok((mut inbound, _)) = listener.accept().await {
            let target = target.clone();
            tokio::spawn(async move {
                if let Ok(mut outbound) = TcpStream::connect(target).await {
                    let _ = copy_bidirectional(&mut inbound, &mut outbound).await;
                }
            });
        }
    }))
}
