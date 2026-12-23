use super::*;

const MINE: &str = "mine";

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_login_over_the_session_of_another_subject_does_not_deadlock_its_erasure() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    for presents_head in [false, true] {
        let replaced = sessions.sign_in(MINE).await?;
        let (_, head) = sessions.refresh(&replaced).await?;
        let head = head.ok_or("the refresh rotates")?;
        let presented = if presents_head { head } else { replaced };
        let mut request = sessions.pool.begin().await?;
        sqlx::query(
            "SELECT 1 FROM baukit_auth_browser_sessions
             WHERE subject = $1 AND (rotated_to IS NULL) = $2 FOR UPDATE",
        )
        .bind(MINE)
        .bind(presents_head)
        .execute(&mut *request)
        .await?;
        let storing = sessions.clone();
        let login =
            tokio::spawn(async move { storing.login(OTHER_SUBJECT, Some(&presented)).await });
        sessions.lock_waiters(1).await?;
        let erasure = sessions.start_erasure(MINE, Eraser::Pool);
        sessions.lock_waiters(2).await?;
        request.rollback().await?;

        assert_eq!(login.await??.0, StatusCode::OK, "head: {presents_head}");
        assert_eq!(erasure.await??, 2, "head: {presents_head}");
        assert_eq!(sessions.rows_of(MINE).await?, 0);
    }
    Ok(())
}

/// Whether an erasure of `subject` ends while a login of `subject` waits for `previous`.
async fn waits_without_its_own_subject(
    sessions: &Sessions,
    subject: &'static str,
    previous: &'static str,
) -> Result<bool, TestError> {
    let cookie = sessions.sign_in(previous).await?;
    let mut transaction = sessions.pool.begin().await?;
    erase_subject_browser_sessions(&mut *transaction, previous).await?;
    let storing = sessions.clone();
    let login = tokio::spawn(async move { storing.login(subject, Some(&cookie)).await });
    sessions.lock_waiters(1).await?;
    let erasure = sessions.start_erasure(subject, Eraser::Pool);
    let ended = tokio::time::timeout(WAIT_LIMIT, async {
        while !erasure.is_finished() {
            if waiting_in(&sessions.pool).await? >= 2 {
                return Ok::<_, sqlx::Error>(false);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(true)
    })
    .await??;
    transaction.commit().await?;
    assert_eq!(login.await??.0, StatusCode::OK);
    erasure.await??;
    Ok(ended)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn logins_lock_two_subjects_in_one_order_whichever_signs_in() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    let mine_signs_in = waits_without_its_own_subject(&sessions, MINE, OTHER_SUBJECT).await?;
    let other_signs_in = waits_without_its_own_subject(&sessions, OTHER_SUBJECT, MINE).await?;
    assert_ne!(mine_signs_in, other_signs_in);
    Ok(())
}
