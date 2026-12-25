use std::{
    io::ErrorKind,
    time::{Duration, Instant},
};

use baukit_runtime::answer_limit::{answered, answered_on, in_transaction};
use baukit_test::{CuttableLink, PostgresTestContainer, start_postgres};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio::time::{sleep, timeout};

const LIMIT: Duration = Duration::from_secs(1);
/// The limit once more, the 5 seconds that the connection has to close, and 2 to spare.
const PLACE_IS_FREE: Duration = Duration::from_secs(8);
const QUERY_CANCELED: &str = "57014";
/// More than the socket buffers of both ends of the link hold.
const LARGE: usize = 64 * 1024 * 1024;

async fn cuttable() -> (PostgresTestContainer, CuttableLink, PgPool) {
    let server = start_postgres().await.expect("start PostgreSQL");
    let link = CuttableLink::open(server.connection_url())
        .await
        .expect("open the link");
    let pool = link.pool_of_one().await.expect("connect");
    (server, link, pool)
}

const LENGTH: &str = "SELECT octet_length($1)";

async fn length(pool: &PgPool, bytes: usize) -> Result<i32, sqlx::Error> {
    let query = sqlx::query_scalar(LENGTH).bind(vec![1_u8; bytes]);
    answered_on(pool, LIMIT, async |connection| {
        query.fetch_one(connection).await
    })
    .await
}

/// sqlx sends the values of a statement only after the server's answer to the first `Parse`.
async fn prepare(pool: &PgPool) {
    let length: i32 = sqlx::query_scalar(LENGTH)
        .bind(vec![1_u8])
        .fetch_one(pool)
        .await
        .expect("prepare the statement");
    assert_eq!(length, 1);
}

fn timed_out(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Io(error) if error.kind() == ErrorKind::TimedOut)
}

async fn backend(pool: &PgPool) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_statement_without_an_answer_fails_and_frees_its_place() {
    let (_server, link, pool) = cuttable().await;
    for bytes in [1, LARGE] {
        prepare(&pool).await;
        link.cut_idle(&pool).await;
        let started = Instant::now();

        let error = length(&pool, bytes).await.expect_err("no answer");

        assert!(timed_out(&error), "{error}");
        let next = timeout(PLACE_IS_FREE, backend(&pool)).await;
        next.expect("the place is free").expect("a new connection");
        println!("{bytes} bytes: next answer after {:?}", started.elapsed());
    }
}

async fn sleep_on(pool: &PgPool, limit: Duration, seconds: f64) -> Result<(), sqlx::Error> {
    answered_on(pool, limit, async |connection| {
        sqlx::query("SELECT pg_sleep($1)")
            .bind(seconds)
            .execute(connection)
            .await
            .map(drop)
    })
    .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn each_statement_of_a_pass_has_its_own_limit() {
    let (_server, _link, pool) = cuttable().await;

    let started = Instant::now();
    let passed = in_transaction(&pool, LIMIT, async |connection| {
        while started.elapsed() <= LIMIT {
            let query = sqlx::query("SELECT pg_sleep(0.3)").execute(&mut *connection);
            answered(LIMIT, query).await?;
        }
        Ok::<_, sqlx::Error>(())
    });

    passed.await.expect("the pass is longer than the limit");
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_dropped_caller_frees_the_place_after_a_cut() {
    let (_server, link, pool) = cuttable().await;
    link.cut_idle(&pool).await;

    timeout(LIMIT / 2, sleep_on(&pool, LIMIT, 0.0))
        .await
        .expect_err("no answer");

    let next = timeout(PLACE_IS_FREE, backend(&pool)).await;
    next.expect("the place is free").expect("a new connection");
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn dropped_callers_put_no_more_statements_on_the_server_than_the_pool_has_places() {
    const PLACES: u32 = 2;
    let server = start_postgres().await.expect("start PostgreSQL");
    let admin = PgPool::connect(server.connection_url())
        .await
        .expect("connect");
    let pool = PgPoolOptions::new()
        .max_connections(PLACES)
        .connect(server.connection_url())
        .await
        .expect("connect");
    let limit = Duration::from_secs(10);

    let mut most = 0;
    for _ in 0..6 {
        timeout(Duration::from_millis(300), sleep_on(&pool, limit, 60.0))
            .await
            .expect_err("the caller gives up");
        let running: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE state = 'active' \
             AND datname = current_database() AND pid <> pg_backend_pid()",
        )
        .fetch_one(&admin)
        .await
        .expect("sessions");
        most = most.max(running);
    }
    assert_eq!(most, i64::from(PLACES));

    timeout(limit * 2, sleep_on(&pool, limit, 0.0))
        .await
        .expect("the server ended the statements")
        .expect("the place is free");
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_server_ends_a_slow_statement_before_the_caller_stops_waiting() {
    let server = start_postgres().await.expect("start PostgreSQL");
    let pool = PgPool::connect(server.connection_url())
        .await
        .expect("connect");

    let error = sleep_on(&pool, LIMIT, 60.0).await.expect_err("too slow");

    let code = error.as_database_error().and_then(|error| error.code());
    assert_eq!(code.as_deref(), Some(QUERY_CANCELED), "{error}");
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn only_a_longer_server_limit_changes_and_only_for_the_transaction() {
    const LIMITS: &str = "SELECT ARRAY[current_setting('statement_timeout'), \
                          current_setting('idle_in_transaction_session_timeout')]";
    let server = start_postgres().await.expect("start PostgreSQL");
    for (own, lent) in [("0", "30s"), ("10min", "30s"), ("1500ms", "1500ms")] {
        let options = server
            .connection_url()
            .parse::<sqlx::postgres::PgConnectOptions>()
            .expect("URL")
            .options([
                ("statement_timeout", own),
                ("idle_in_transaction_session_timeout", own),
            ]);
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("connect");

        let inside: Vec<String> = answered_on(&pool, Duration::from_secs(35), async |connection| {
            sqlx::query_scalar(LIMITS).fetch_one(connection).await
        })
        .await
        .expect("limits");
        let after: Vec<String> = sqlx::query_scalar(LIMITS)
            .fetch_one(&pool)
            .await
            .expect("limits");

        assert_eq!(inside, [lent, lent]);
        assert_eq!(after, [own, own]);
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn closing_the_pool_does_not_wait_for_a_dropped_statement() {
    let server = start_postgres().await.expect("start PostgreSQL");
    let pool = PgPool::connect(server.connection_url())
        .await
        .expect("connect");
    let limit = Duration::from_secs(60);
    timeout(LIMIT, sleep_on(&pool, limit, 60.0))
        .await
        .expect_err("the caller gives up");
    sleep(Duration::from_millis(100)).await;

    timeout(Duration::from_secs(10), pool.close())
        .await
        .expect("the pool closes");
}
