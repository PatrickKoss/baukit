use std::error::Error;

use baukit_erasure::ProductErasure as _;
use jiff::{SignedDuration, Timestamp};

use {{ context.app_crate }}_postgres::PostgresProfileErasure;

use crate::support::{
    browser_sessions::{insert_data_key, insert_session},
    database,
};

const ERASED: &str = "erased-subject";
const KEPT: &str = "kept-subject";

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn profile_erasure_deletes_only_the_erased_subjects_browser_sessions()
-> Result<(), Box<dyn Error>> {
    let (_container, pool) = database::start().await?;
    let expires_at = Timestamp::now() + SignedDuration::from_hours(24);
    insert_data_key(&pool).await?;
    insert_session(&pool, ERASED, expires_at).await?;
    insert_session(&pool, ERASED, expires_at).await?;
    insert_session(&pool, KEPT, expires_at).await?;

    let mut work = baukit_erasure::PgUnitOfWork::new(pool.begin().await?);
    PostgresProfileErasure::default()
        .erase(&mut work, ERASED)
        .await?;
    work.into_transaction().commit().await?;

    let subjects: Vec<String> =
        sqlx::query_scalar("SELECT subject FROM baukit_auth_browser_sessions")
            .fetch_all(&pool)
            .await?;
    assert_eq!(subjects, [KEPT]);
    Ok(())
}
