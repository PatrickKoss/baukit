//! What a hook can do to the transaction it was lent, and which of it a check refuses.
use std::{
    pin::pin,
    task::{Context, Poll, Waker},
};

use baukit_core::savepoint::{
    BEGIN_LENT, Savepoint, TRANSACTION_ENDED, lend_transaction, require_lent_transaction,
    take_back_transaction,
};
use sqlx::{Connection as _, Executor as _, PgConnection};

use crate::savepoint::{TestResult, notes, stored, write};

const ABORTED: &str = "25P02";

#[derive(Clone, Copy, Debug)]
enum Hook {
    Writes,
    CommitsNested,
    RollsBackNested,
    DropsNested,
    UndoesAnError,
    ClosesASavepoint,
    LendsOn,
    LendsOnAndNeverTakesBack,
    HidesAnError,
    DropsBegin,
    /// Sends statements as SQL text, which sqlx does not count.
    Sends(&'static [&'static str]),
}

impl Hook {
    /// sqlx takes a transaction that was opened as SQL text for none. Its `begin` then sends a
    /// `BEGIN` instead of a savepoint, and the end of that ends the lent transaction.
    const fn begins_through_sqlx(self) -> bool {
        matches!(
            self,
            Self::CommitsNested | Self::RollsBackNested | Self::DropsNested | Self::UndoesAnError
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Verdict {
    Accepted,
    Aborted,
    Ended,
}

/// Each hook writes one row before its step. The last column lists the rows of a refused
/// transaction that stay stored.
const SHAPES: [(Hook, Verdict, &[&str]); 16] = [
    (Hook::Writes, Verdict::Accepted, &[]),
    (Hook::CommitsNested, Verdict::Accepted, &[]),
    (Hook::RollsBackNested, Verdict::Accepted, &[]),
    (Hook::DropsNested, Verdict::Accepted, &[]),
    (Hook::UndoesAnError, Verdict::Accepted, &[]),
    (Hook::ClosesASavepoint, Verdict::Accepted, &[]),
    (Hook::LendsOn, Verdict::Accepted, &[]),
    (Hook::LendsOnAndNeverTakesBack, Verdict::Accepted, &[]),
    (Hook::HidesAnError, Verdict::Aborted, &[]),
    (Hook::DropsBegin, Verdict::Ended, &[]),
    (
        Hook::Sends(&["COMMIT"]),
        Verdict::Ended,
        &["before", "hook"],
    ),
    (Hook::Sends(&["ROLLBACK"]), Verdict::Ended, &[]),
    (
        Hook::Sends(&["COMMIT", "BEGIN"]),
        Verdict::Ended,
        &["before", "hook"],
    ),
    (
        Hook::Sends(&["ROLLBACK", "BEGIN", "INSERT INTO notes VALUES ('late')"]),
        Verdict::Ended,
        &[],
    ),
    (
        Hook::Sends(&["COMMIT AND CHAIN"]),
        Verdict::Ended,
        &["before", "hook"],
    ),
    (
        Hook::Sends(&["BEGIN; DELETE FROM notes WHERE body = 'none'; COMMIT;"]),
        Verdict::Ended,
        &["before", "hook"],
    ),
];

async fn run(hook: Hook, connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    write(connection, "hook").await?;
    match hook {
        Hook::Writes => {}
        Hook::CommitsNested => connection.begin().await?.commit().await?,
        Hook::RollsBackNested => connection.begin().await?.rollback().await?,
        Hook::DropsNested => drop(connection.begin().await?),
        Hook::UndoesAnError => {
            let mut nested = connection.begin().await?;
            assert!(nested.execute("SELECT 1 / 0").await.is_err());
            nested.rollback().await?;
        }
        Hook::ClosesASavepoint => {
            let savepoint = Savepoint::open(connection).await?;
            savepoint.close(Ok(()), |error: sqlx::Error| error).await?;
        }
        Hook::LendsOn => {
            lend_transaction(connection).await?;
            take_back_transaction(connection).await?;
        }
        Hook::LendsOnAndNeverTakesBack => lend_transaction(connection).await?,
        Hook::HidesAnError => assert!(connection.execute("SELECT 1 / 0").await.is_err()),
        Hook::DropsBegin => {
            let mut context = Context::from_waker(Waker::noop());
            while let Poll::Ready(answered) = pin!(connection.begin()).poll(&mut context) {
                assert!(answered.is_ok());
            }
        }
        Hook::Sends(statements) => {
            for statement in statements {
                connection.execute(*statement).await?;
            }
        }
    }
    Ok(())
}

fn verdict(checked: &Result<(), sqlx::Error>) -> Option<Verdict> {
    match checked {
        Ok(()) => Some(Verdict::Accepted),
        Err(sqlx::Error::Protocol(text)) if text == TRANSACTION_ENDED => Some(Verdict::Ended),
        Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some(ABORTED) => {
            Some(Verdict::Aborted)
        }
        Err(_) => None,
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_lent_transaction_is_accepted_only_while_it_can_commit_everything() -> TestResult {
    let (_database, pool) = notes().await?;
    for (hook, expected, durable) in SHAPES {
        sqlx::query("TRUNCATE notes").execute(&pool).await?;
        let mut transaction = pool.begin_with(BEGIN_LENT).await?;
        write(&mut transaction, "before").await?;
        run(hook, &mut transaction).await?;
        let checked = require_lent_transaction(&mut transaction).await;
        assert_eq!(verdict(&checked), Some(expected), "{hook:?}: {checked:?}");
        if expected == Verdict::Accepted {
            run(hook, &mut transaction).await?;
            require_lent_transaction(&mut transaction).await?;
            transaction.commit().await?;
            assert_eq!(stored(&pool).await?, ["before", "hook", "hook"], "{hook:?}");
        } else {
            drop(transaction);
            assert_eq!(stored(&pool).await?, durable, "{hook:?}");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn code_that_borrows_a_transaction_can_lend_it_on() -> TestResult {
    let (_database, pool) = notes().await?;
    for (hook, expected, _) in SHAPES {
        for opened_as_text in [false, true] {
            sqlx::query("TRUNCATE notes").execute(&pool).await?;
            let mut connection = pool.acquire().await?.detach();
            if opened_as_text {
                connection.execute(BEGIN_LENT).await?;
            }
            let mut owned = pool.begin_with(BEGIN_LENT).await?;
            let borrowed = if opened_as_text {
                &mut connection
            } else {
                &mut *owned
            };
            lend_transaction(borrowed).await?;
            run(hook, borrowed).await?;
            let expected = if opened_as_text && hook.begins_through_sqlx() {
                Verdict::Ended
            } else {
                expected
            };
            let inner = take_back_transaction(borrowed).await;
            let outer = take_back_transaction(borrowed).await;
            assert_eq!(verdict(&inner), Some(expected), "{hook:?}: {inner:?}");
            let accepted = expected == Verdict::Accepted;
            assert_eq!(outer.is_ok(), accepted, "{hook:?}: {outer:?}");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_connection_without_a_transaction_cannot_be_lent() -> TestResult {
    let (_database, pool) = notes().await?;
    let mut connection = pool.acquire().await?;
    assert!(lend_transaction(&mut connection).await.is_err());
    Ok(())
}
