use std::{
    io::ErrorKind,
    time::{Duration, Instant},
};

use baukit_core::answer_limit::{answered, answered_on, on_connection};
use baukit_test::{CuttableLink, PostgresTestContainer, start_postgres};
use sqlx::PgPool;
use tokio::time::timeout;

const LIMIT: Duration = Duration::from_millis(300);
/// The limit and the 5 seconds that the connection has to close.
const PLACE_IS_FREE: Duration = Duration::from_secs(8);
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

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn each_statement_of_a_pass_has_its_own_limit() {
    let (_server, _link, pool) = cuttable().await;
    let first = backend(&pool).await.expect("backend");

    let passed = on_connection(&pool, async |connection| {
        for _ in 0..4 {
            let query = sqlx::query("SELECT pg_sleep(0.1)").execute(&mut *connection);
            answered(LIMIT, query).await?;
        }
        Ok::<_, sqlx::Error>(())
    });

    passed.await.expect("the pass is longer than the limit");
    assert_eq!(backend(&pool).await.expect("backend"), first);
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_dropped_caller_frees_the_place_too() {
    let (_server, link, pool) = cuttable().await;
    link.cut_idle(&pool).await;

    let work = on_connection(&pool, async |connection| {
        sqlx::query("SELECT 1").execute(connection).await
    });
    timeout(LIMIT, work).await.expect_err("no answer");

    let next = timeout(PLACE_IS_FREE, backend(&pool)).await;
    next.expect("the place is free").expect("a new connection");
}
