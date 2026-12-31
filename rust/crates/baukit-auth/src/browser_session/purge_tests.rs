use baukit_core::maintenance::{PURGE_BATCH, PurgeBatch};

use super::{
    super::super::{purge_browser_sessions, store::purges},
    *,
};

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_purge_leaves_a_family_with_a_locked_row_to_the_next_run() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    for subject in [QUOTED_SUBJECT, OTHER_SUBJECT] {
        let first = sessions.sign_in(subject).await?;
        let (_, second) = sessions.refresh(&first).await?;
        let second = second.ok_or("the refresh rotates")?;
        sessions.idp.refuses.store(true, Ordering::SeqCst);
        let refused = sessions.refresh(&second).await?;
        assert_eq!(refused.0, StatusCode::UNAUTHORIZED);
        sessions.idp.refuses.store(false, Ordering::SeqCst);
    }
    let purge = async || -> Result<u64, TestError> {
        let after_the_end = FakeClock::new().now() + SignedDuration::from_secs(1);
        let families = std::num::NonZeroU32::new(10).ok_or("no families")?;
        let purge = purge_browser_sessions(&sessions.pool, after_the_end, families);
        Ok(tokio::time::timeout(WAIT_LIMIT, purge).await??)
    };
    let mut request = sessions.pool.begin().await?;
    sqlx::query(
        "SELECT 1 FROM baukit_auth_browser_sessions
         WHERE subject = $1 AND rotated_to IS NOT NULL FOR UPDATE",
    )
    .bind(QUOTED_SUBJECT)
    .execute(&mut *request)
    .await?;

    assert_eq!(purge().await?, 2);
    assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 2);
    request.rollback().await?;
    assert_eq!(purge().await?, 2);
    Ok(())
}

/// Stores `families` revoked families of one row each.
async fn store_ended(pool: &PgPool, families: i32) -> TestResult {
    sqlx::query(
        "INSERT INTO baukit_auth_browser_sessions
             (id, secret_hash, family_id, subject, created_at, last_used_at,
              idle_expires_at, absolute_expires_at, revoked_at)
         SELECT family, decode(repeat('00', 32), 'hex'), family, $2, ended, ended, ended, ended,
                ended
         FROM generate_series(1, $1) AS number,
              LATERAL (SELECT lpad(to_hex(number), 32, '0')::uuid AS family,
                              now() - INTERVAL '30 days' AS ended) AS session",
    )
    .bind(families)
    .bind(QUOTED_SUBJECT)
    .execute(pool)
    .await?;
    Ok(())
}

/// Runs the purge of the maintenance job until a batch reports that nothing is left.
async fn run_purge(pool: &PgPool) -> Result<Vec<PurgeBatch>, TestError> {
    let purges = purges(pool);
    let purge = purges.as_slice().first().ok_or("no purge")?;
    let mut batches = Vec::new();
    loop {
        let batch = tokio::time::timeout(WAIT_LIMIT, purge.batch(Timestamp::now())).await??;
        batches.push(batch);
        if !batch.more {
            return Ok(batches);
        }
        assert!(batches.len() < 20, "the run does not end: {batches:?}");
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_purge_run_steps_over_locked_families_in_full_batches() -> TestResult {
    const LOCK_FIRST: &str = "SELECT 1 FROM baukit_auth_browser_sessions
         WHERE id IN (SELECT id FROM baukit_auth_browser_sessions ORDER BY id LIMIT $1)
         FOR UPDATE";
    let batch = i32::try_from(PURGE_BATCH.get())?;
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    store_ended(&sessions.pool, 11 * batch).await?;

    let mut request = sessions.pool.begin().await?;
    let lock = sqlx::query(LOCK_FIRST).bind(batch - 1);
    lock.execute(&mut *request).await?;
    let batches = run_purge(&sessions.pool).await?;
    assert_eq!(batches.len(), 11, "{batches:?}");
    assert_eq!(
        sessions.rows_of(QUOTED_SUBJECT).await?,
        i64::from(batch - 1)
    );
    request.rollback().await?;
    run_purge(&sessions.pool).await?;
    assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 0);

    store_ended(&sessions.pool, batch).await?;
    let mut requests = sessions.pool.begin().await?;
    let lock = sqlx::query(LOCK_FIRST).bind(batch);
    lock.execute(&mut *requests).await?;
    assert_eq!(run_purge(&sessions.pool).await?, [PurgeBatch::default()]);
    requests.rollback().await?;
    run_purge(&sessions.pool).await?;
    assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_purge_without_an_answer_fails_and_gives_its_place_back() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let holder = PgPool::connect(postgres.connection_url()).await?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .test_before_acquire(false)
        .connect(postgres.connection_url())
        .await?;
    let mut locked = holder.begin().await?;
    sqlx::raw_sql(
        "LOCK TABLE api_tokens, baukit_auth_browser_sessions, baukit_auth_erased_sessions,
             credential_usage, pending_actions, spend_holds",
    )
    .execute(&mut *locked)
    .await?;
    let purges = crate::purges(&pool);
    assert_eq!(purges.as_slice().len(), 6);
    for purge in purges.as_slice() {
        drop(pool.acquire().await?);
        while pool.num_idle() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        tokio::time::pause();
        let batch = purge.batch(Timestamp::now());
        let failed = tokio::time::timeout(Duration::from_hours(1), batch).await;
        tokio::time::resume();

        assert!(failed.map_err(|_| "the purge has no limit")?.is_err());
        let place = tokio::time::timeout(WAIT_LIMIT, pool.acquire()).await;
        place.map_err(|_| "the purge kept its place in the pool")??;
    }
    Ok(())
}
