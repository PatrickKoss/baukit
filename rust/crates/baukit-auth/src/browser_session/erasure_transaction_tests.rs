use std::{pin::pin, task::Poll};

use baukit_credential_vault::managed::RowWriteError;
use sqlx::{Connection as _, PgConnection};

use super::{
    super::{
        super::{
            session_locks::subject_key,
            store::{SessionAccess, SessionRow, SessionStore, SessionTransaction},
        },
        refresh::CapturedLogs,
    },
    *,
};

const SLOW_STATEMENT: Duration = Duration::from_millis(1_200);

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_that_waits_logs_no_form_of_the_subject() -> TestResult {
    let hex: String = QUOTED_SUBJECT
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let lock_key = subject_key(QUOTED_SUBJECT).to_string();
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    for eraser in [Eraser::Pool, Eraser::Transaction] {
        let cookie = sessions.sign_in(QUOTED_SUBJECT).await?;
        sessions.idp.hold();
        let refresh = sessions.start_refresh(&cookie);
        sessions.idp.holds(1).await?;
        let logs = CapturedLogs::default();
        let writer = logs.clone();
        let guard = baukit_test::capture_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::DEBUG)
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish(),
        );

        let erasure = sessions.start_erasure(QUOTED_SUBJECT, eraser);
        sessions.lock_waiters(1).await?;
        tokio::time::sleep(SLOW_STATEMENT).await;
        sessions.idp.release();
        assert_eq!(refresh.await??.0, StatusCode::OK);
        assert_eq!(erasure.await??, 2);

        drop(guard);
        let logs = logs.text()?;
        assert!(logs.contains("slow statement"), "{eraser:?}: {logs}");
        assert!(logs.contains("DELETE FROM baukit_auth_browser_sessions"));
        for form in [QUOTED_SUBJECT, "ünï", hex.as_str(), lock_key.as_str()] {
            assert!(!logs.contains(form), "{eraser:?}: {logs}");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_runs_on_a_pool_a_connection_and_a_transaction() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;

    sessions.sign_in(QUOTED_SUBJECT).await?;
    let by_pool = erase_subject_browser_sessions(&sessions.pool, QUOTED_SUBJECT).await?;
    sessions.sign_in(QUOTED_SUBJECT).await?;
    let mut pooled = sessions.pool.acquire().await?;
    let by_pooled = erase_subject_browser_sessions(&mut *pooled, QUOTED_SUBJECT).await?;
    sessions.sign_in(QUOTED_SUBJECT).await?;
    let mut single = PgConnection::connect(postgres.connection_url()).await?;
    let by_connection = erase_subject_browser_sessions(&mut single, QUOTED_SUBJECT).await?;
    sessions.sign_in(QUOTED_SUBJECT).await?;
    let mut transaction = single.begin().await?;
    let by_transaction = erase_subject_browser_sessions(&mut *transaction, QUOTED_SUBJECT).await?;
    transaction.commit().await?;

    assert_eq!([by_pool, by_pooled, by_connection, by_transaction], [1; 4]);
    assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_outside_a_transaction_keeps_its_lock_while_it_deletes() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    sessions.sign_in(QUOTED_SUBJECT).await?;
    let mut idle = PgConnection::connect(postgres.connection_url()).await?;
    let mut holder = sessions.pool.begin().await?;
    sqlx::query("SELECT 1 FROM baukit_auth_browser_sessions WHERE subject = $1 FOR UPDATE")
        .bind(QUOTED_SUBJECT)
        .execute(&mut *holder)
        .await?;

    let erasure =
        tokio::spawn(
            async move { erase_subject_browser_sessions(&mut idle, QUOTED_SUBJECT).await },
        );
    sessions.lock_waiters(1).await?;
    let free: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock_shared($1)")
        .bind(subject_key(QUOTED_SUBJECT))
        .fetch_one(&sessions.pool)
        .await?;
    holder.rollback().await?;

    assert!(!free, "a refresh can start while the erasure deletes");
    assert_eq!(erasure.await??, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_blocks_its_subject_until_the_callers_transaction_ends() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    for commits in [false, true] {
        let cookie = sessions.sign_in(QUOTED_SUBJECT).await?;
        let mut transaction = sessions.pool.begin().await?;
        let erased = erase_subject_browser_sessions(&mut *transaction, QUOTED_SUBJECT).await?;
        assert_eq!(erased, 1);
        let storing = sessions.clone();
        let login = tokio::spawn(async move { storing.login(QUOTED_SUBJECT, None).await });
        sessions.lock_waiters(1).await?;
        assert!(!login.is_finished(), "the erasure gave the lock up");
        if commits {
            transaction.commit().await?;
        } else {
            transaction.rollback().await?;
        }

        assert_eq!(login.await??.0, StatusCode::OK);
        let kept = sessions.refresh(&cookie).await?.0 == StatusCode::OK;
        assert_eq!(kept, !commits);
        let again = sessions.start_erasure(QUOTED_SUBJECT, Eraser::Transaction);
        assert_eq!(again.await??, if commits { 1 } else { 3 });
        assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 0);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_between_a_failed_commit_and_its_retry_ends_the_session() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    for erases in [false, true] {
        let cookie = sessions.sign_in(QUOTED_SUBJECT).await?;
        sessions.idp.hold();
        let refresh = sessions.start_refresh(&cookie);
        sessions.idp.holds(1).await?;
        let erasure = erases.then(|| sessions.start_erasure(QUOTED_SUBJECT, Eraser::Pool));
        if erases {
            sessions.lock_waiters(1).await?;
        }
        let ended: bool = sqlx::query_scalar(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
             WHERE datname = current_database() AND state = 'idle in transaction'",
        )
        .fetch_one(&sessions.pool)
        .await?;
        assert!(ended);
        if let Some(erasure) = erasure {
            assert_eq!(erasure.await??, 1);
        }
        sessions.idp.release();

        let (status, successor) = refresh.await??;
        let expected = if erases {
            (StatusCode::UNAUTHORIZED, 0)
        } else {
            (StatusCode::OK, 2)
        };
        assert_eq!((status, sessions.rows_of(QUOTED_SUBJECT).await?), expected);
        assert!(successor.is_some());
        erase_subject_browser_sessions(&sessions.pool, QUOTED_SUBJECT).await?;
    }
    Ok(())
}

/// The port of a product whose adapter erases sessions. Its future has to be `Send`.
trait ErasureStep {
    fn erase(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> impl Future<Output = Result<u64, sqlx::Error>> + Send;
}

struct SessionStep;

impl ErasureStep for SessionStep {
    async fn erase(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> Result<u64, sqlx::Error> {
        erase_subject_browser_sessions(&mut *connection, subject).await
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_spawned_erasure_step_runs_in_its_transaction() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    sessions.sign_in(QUOTED_SUBJECT).await?;
    let pool = sessions.pool.clone();
    let subject = QUOTED_SUBJECT.to_owned();

    let step = tokio::spawn(async move {
        let mut transaction = pool.begin().await?;
        let erased = SessionStep.erase(&mut transaction, &subject).await?;
        transaction.commit().await?;
        Ok::<_, sqlx::Error>(erased)
    });

    assert_eq!(step.await??, 1);
    assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 0);
    Ok(())
}

/// Polls `future` once and drops it, as a timeout does while a round trip is under way.
async fn cancel_after_one_poll(future: impl Future) -> bool {
    let mut future = pin!(future);
    std::future::poll_fn(|context| Poll::Ready(future.as_mut().poll(context).is_pending())).await
}

async fn create_caller_writes(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("CREATE TABLE caller_writes (number integer)")
        .execute(pool)
        .await?;
    Ok(())
}

async fn write(connection: &mut PgConnection, number: i32) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO caller_writes VALUES ($1)")
        .bind(number)
        .execute(connection)
        .await?;
    Ok(())
}

async fn written(pool: &PgPool) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar("SELECT number FROM caller_writes ORDER BY number")
        .fetch_all(pool)
        .await
}

fn code(error: &sqlx::Error) -> Option<String> {
    Some(error.as_database_error()?.code()?.into_owned())
}

const IN_FAILED_TRANSACTION: &str = "25P02";
const SERIALIZATION_FAILURE: &str = "40001";

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_in_a_failed_transaction_keeps_it_failed() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    create_caller_writes(&sessions.pool).await?;
    sessions.sign_in(QUOTED_SUBJECT).await?;

    let mut failed = sessions.pool.begin().await?;
    write(&mut failed, 1).await?;
    let division = sqlx::query("SELECT 1/0").execute(&mut *failed).await;
    assert!(division.is_err());
    let erasure = erase_subject_browser_sessions(&mut *failed, QUOTED_SUBJECT).await;
    let refused = erasure.err().ok_or("the transaction had failed")?;
    assert_eq!(code(&refused).as_deref(), Some(IN_FAILED_TRANSACTION));
    let mut later = Vec::new();
    for number in 2..=5 {
        later.push(write(&mut failed, number).await.is_ok());
    }
    failed.rollback().await?;
    assert_eq!(
        (later, written(&sessions.pool).await?),
        (vec![false; 4], vec![])
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_cancelled_erasure_leaves_the_callers_transaction_open() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    create_caller_writes(&sessions.pool).await?;
    sessions.sign_in(QUOTED_SUBJECT).await?;

    let mut cancelled = sessions.pool.begin().await?;
    write(&mut cancelled, 1).await?;
    let erasure = erase_subject_browser_sessions(&mut *cancelled, QUOTED_SUBJECT);
    assert!(cancel_after_one_poll(erasure).await);
    for number in 2..=4 {
        write(&mut cancelled, number).await?;
    }
    cancelled.rollback().await?;
    assert_eq!(written(&sessions.pool).await?, Vec::<i32>::new());

    let mut idle = PgConnection::connect(postgres.connection_url()).await?;
    let erasure = erase_subject_browser_sessions(&mut idle, QUOTED_SUBJECT);
    assert!(cancel_after_one_poll(erasure).await);
    write(&mut idle, 6).await?;
    idle.close().await?;
    assert_eq!(written(&sessions.pool).await?, [6]);
    assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_repeatable_read_erasure_misses_a_later_login_and_fails_on_a_refresh() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    let snapshot = async || -> Result<_, sqlx::Error> {
        let mut transaction = sessions
            .pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
            .await?;
        sqlx::query("SELECT 1").execute(&mut *transaction).await?;
        Ok(transaction)
    };

    let mut transaction = snapshot().await?;
    let cookie = sessions.sign_in(QUOTED_SUBJECT).await?;
    let missed = erase_subject_browser_sessions(&mut *transaction, QUOTED_SUBJECT).await?;
    transaction.commit().await?;
    assert_eq!((missed, sessions.rows_of(QUOTED_SUBJECT).await?), (0, 1));

    let mut transaction = snapshot().await?;
    assert_eq!(sessions.refresh(&cookie).await?.0, StatusCode::OK);
    let erasure = erase_subject_browser_sessions(&mut *transaction, QUOTED_SUBJECT).await;
    let refused = erasure.err().ok_or("the refresh changed a row")?;
    assert_eq!(code(&refused).as_deref(), Some(SERIALIZATION_FAILURE));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_session_row_is_not_written_again_after_its_transaction_failed() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    let store = postgres_store(&sessions.pool).await?;
    let access = SessionAccess::SignIn {
        subject: QUOTED_SUBJECT.to_owned(),
        previous: None,
    };
    let now = Timestamp::now();
    let row = SessionRow {
        id: Uuid::now_v7(),
        secret_hash: vec![0; 32],
        family_id: Uuid::now_v7(),
        subject: QUOTED_SUBJECT.to_owned(),
        tokens: None,
        created_at: now,
        last_used_at: now,
        idle_expires_at: now,
        absolute_expires_at: now,
        revoked_at: Some(now),
        rotated_to: None,
        grace_expires_at: None,
        grace_until: None,
    };
    let mut transaction = store.begin(&access).await?;
    transaction.insert(&row).await?;
    let unknown = transaction.mark_rotated(row.id, Uuid::now_v7()).await;
    assert!(unknown.is_err(), "the successor does not exist");
    let transaction = tokio::sync::Mutex::new(transaction);
    let attempts = AtomicUsize::new(0);

    let stored = store
        .keys()
        .store_row(async |_| {
            attempts.fetch_add(1, Ordering::SeqCst);
            let stored = transaction.lock().await.insert(&row).await;
            assert!(matches!(stored, Err(RowWriteError::Other(_))));
            stored
        })
        .await;

    assert!(stored.is_err());
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    drop(transaction);
    assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 0);
    Ok(())
}
