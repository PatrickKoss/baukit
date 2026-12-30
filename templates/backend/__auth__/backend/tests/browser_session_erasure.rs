use std::error::Error;

use baukit_erasure::ProductErasure as _;
use jiff::{SignedDuration, Timestamp};

use {{ context.app_crate }}_bin::profile_erasure;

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
    profile_erasure(pool.clone())?
        .erase(&mut work, ERASED)
        .await?;
    work.into_transaction().commit().await?;

    let subjects: Vec<String> =
        sqlx::query_scalar("SELECT subject FROM baukit_auth_browser_sessions")
            .fetch_all(&pool)
            .await?;
    assert_eq!(subjects, [KEPT]);
    let told_of_the_erasure: i64 =
        sqlx::query_scalar("SELECT count(*) FROM baukit_auth_erased_sessions")
            .fetch_one(&pool)
            .await?;
    assert_eq!(told_of_the_erasure, 2);
    Ok(())
}
