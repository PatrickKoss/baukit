//! The state of a connection after a check refused its transaction.
use std::{
    pin::pin,
    task::{Context, Poll, Waker},
};

use baukit_core::savepoint::{
    BEGIN_LENT, TRANSACTION_ENDED, lend_transaction, require_lent_transaction,
    require_open_transaction, take_back_transaction,
};
use baukit_test::PostgresTestContainer;
use sqlx::{Connection as _, Executor as _, PgConnection, PgPool, postgres::PgPoolOptions};

use crate::savepoint::{TestResult, notes, stored, write};

/// What a hook does after it wrote a row.
#[derive(Clone, Copy, Debug)]
struct Hook {
    drops_begin: bool,
    sends: &'static [&'static str],
}

const fn drops_begin_and_sends(sends: &'static [&'static str]) -> Hook {
    Hook {
        drops_begin: true,
        sends,
    }
}

const fn sends(sends: &'static [&'static str]) -> Hook {
    Hook {
        drops_begin: false,
        sends,
    }
}

const LATE: &str = "INSERT INTO notes VALUES ('late')";
const NONE: &[&str] = &[];
const COMMITTED: &[&str] = &["before", "hook"];

/// Each hook leaves its transaction or another one behind. The last column lists the rows that stay
/// stored.
const ENDINGS: [(Hook, &[&str]); 8] = [
    (drops_begin_and_sends(&[]), NONE),
    (drops_begin_and_sends(&["BEGIN"]), NONE),
    (drops_begin_and_sends(&["BEGIN", LATE]), NONE),
    (sends(&["COMMIT"]), COMMITTED),
    (sends(&["COMMIT", "BEGIN", LATE]), COMMITTED),
    (sends(&["COMMIT AND CHAIN", LATE]), COMMITTED),
    (sends(&["ROLLBACK"]), NONE),
    (sends(&["ROLLBACK", "BEGIN", LATE]), NONE),
];

impl Hook {
    async fn run(self, connection: &mut PgConnection) -> Result<(), sqlx::Error> {
        write(connection, "hook").await?;
        if self.drops_begin {
            drop_begin(connection);
        }
        for statement in self.sends {
            connection.execute(*statement).await?;
        }
        Ok(())
    }
}

fn drop_begin(connection: &mut PgConnection) {
    let mut context = Context::from_waker(Waker::noop());
    while let Poll::Ready(answered) = pin!(connection.begin()).poll(&mut context) {
        assert!(answered.is_ok());
    }
}

/// A pool with one connection, and a second pool that sees only committed rows.
async fn pool_and_observer() -> TestResult<(PostgresTestContainer, PgPool, PgPool)> {
    let (database, observer) = notes().await?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(database.connection_url())
        .await?;
    Ok((database, pool, observer))
}

fn is_ended(checked: &Result<(), sqlx::Error>) -> bool {
    matches!(checked, Err(sqlx::Error::Protocol(text)) if text == TRANSACTION_ENDED)
}

async fn check_next_borrower(
    pool: &PgPool,
    observer: &PgPool,
    durable: &[&str],
    case: &str,
) -> TestResult {
    let written = pool.execute("INSERT INTO notes VALUES ('next')").await;
    assert!(written.is_ok(), "{case}: {written:?}");
    let mut transaction = pool.begin().await?;
    write(&mut transaction, "next").await?;
    transaction.commit().await?;
    let expected = [durable, &["next", "next"]].concat();
    assert_eq!(stored(observer).await?, expected, "{case}");
    observer.execute("TRUNCATE notes").await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_refused_transaction_leaves_a_clean_connection_in_the_pool() -> TestResult {
    let (_database, pool, observer) = pool_and_observer().await?;
    for (hook, durable) in ENDINGS {
        let mut transaction = pool.begin_with(BEGIN_LENT).await?;
        write(&mut transaction, "before").await?;
        hook.run(&mut transaction).await?;
        let checked = require_lent_transaction(&mut transaction).await;
        assert!(is_ended(&checked), "{hook:?}: {checked:?}");
        drop(transaction);
        check_next_borrower(&pool, &observer, durable, &format!("{hook:?}")).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_refusal_without_a_mark_leaves_a_clean_connection_in_the_pool() -> TestResult {
    let (_database, pool, observer) = pool_and_observer().await?;
    for sends in [NONE, &["BEGIN"], &["BEGIN", LATE]] {
        let hook = drops_begin_and_sends(sends);
        let mut transaction = pool.begin().await?;
        write(&mut transaction, "before").await?;
        hook.run(&mut transaction).await?;
        let checked = require_open_transaction(&mut transaction).await;
        assert!(is_ended(&checked), "{hook:?}: {checked:?}");
        drop(transaction);
        check_next_borrower(&pool, &observer, NONE, &format!("{hook:?}")).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_refusal_inside_a_nested_transaction_leaves_a_clean_connection() -> TestResult {
    let (_database, pool, observer) = pool_and_observer().await?;
    for (hook, durable) in ENDINGS {
        let mut outer = pool.begin().await?;
        write(&mut outer, "before").await?;
        let mut inner = outer.begin().await?;
        lend_transaction(&mut inner).await?;
        hook.run(&mut inner).await?;
        let checked = take_back_transaction(&mut inner).await;
        assert!(is_ended(&checked), "{hook:?}: {checked:?}");
        drop(inner);
        drop(outer);
        check_next_borrower(&pool, &observer, durable, &format!("{hook:?}")).await?;
    }
    Ok(())
}

/// Sent as statements of their own, these writes would be stored one by one.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_refused_transaction_that_sqlx_still_counts_takes_no_more_writes() -> TestResult {
    let (_database, pool, observer) = pool_and_observer().await?;
    let mut transaction = pool.begin_with(BEGIN_LENT).await?;
    transaction.execute("ROLLBACK").await?;
    transaction.execute("BEGIN").await?;
    let checked = require_lent_transaction(&mut transaction).await;
    assert!(is_ended(&checked), "{checked:?}");
    assert!(write(&mut transaction, "late").await.is_err());
    drop(transaction);
    check_next_borrower(&pool, &observer, NONE, "a write after the refusal").await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_failed_statement_does_not_end_the_transaction() -> TestResult {
    let (_database, pool, _observer) = pool_and_observer().await?;
    let mut connection = pool.acquire().await?;
    connection.execute(BEGIN_LENT).await?;
    connection
        .execute("SET LOCAL statement_timeout = '20ms'")
        .await?;
    assert!(connection.execute("SELECT pg_sleep(5)").await.is_err());
    let checked = take_back_transaction(&mut connection).await;
    assert!(checked.is_err() && !is_ended(&checked), "{checked:?}");
    assert!(
        write(&mut connection, "late").await.is_err(),
        "the transaction still waits for the rollback of its owner"
    );
    connection.execute("ROLLBACK").await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_lost_connection_keeps_the_answer_of_each_check() -> TestResult {
    let (_database, pool, observer) = pool_and_observer().await?;
    for ended in [false, true] {
        let mut transaction = pool.begin_with(BEGIN_LENT).await?;
        let backend: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *transaction)
            .await?;
        if ended {
            drop_begin(&mut transaction);
        }
        sqlx::query("SELECT pg_terminate_backend($1, 5000)")
            .bind(backend)
            .execute(&observer)
            .await?;
        let checked = if ended {
            require_open_transaction(&mut transaction).await
        } else {
            take_back_transaction(&mut transaction).await
        };
        assert!(checked.is_err());
        assert_eq!(is_ended(&checked), ended, "{checked:?}");
        drop(transaction);
        check_next_borrower(&pool, &observer, NONE, "a lost connection").await?;
    }
    Ok(())
}
