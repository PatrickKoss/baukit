use sqlx::{Connection as _, PgConnection};

use super::{super::refresh::CapturedLogs, *};

const SLOW_STATEMENT: Duration = Duration::from_millis(1_200);

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_that_waits_logs_no_form_of_the_subject() -> TestResult {
    let hex: String = QUOTED_SUBJECT
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect();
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
        for form in [QUOTED_SUBJECT, "ünï", hex.as_str()] {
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
    let by_pooled = erase_subject_browser_sessions(&mut pooled, QUOTED_SUBJECT).await?;
    sessions.sign_in(QUOTED_SUBJECT).await?;
    let mut single = PgConnection::connect(postgres.connection_url()).await?;
    let by_connection = erase_subject_browser_sessions(&mut single, QUOTED_SUBJECT).await?;
    sessions.sign_in(QUOTED_SUBJECT).await?;
    let mut transaction = single.begin().await?;
    let by_transaction = erase_subject_browser_sessions(&mut transaction, QUOTED_SUBJECT).await?;
    transaction.commit().await?;

    assert_eq!([by_pool, by_pooled, by_connection, by_transaction], [1; 4]);
    assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 0);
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
        assert!(!login.is_finished(), "the savepoint gave the lock up");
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
