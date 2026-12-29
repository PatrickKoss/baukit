//! Docker-gated tests that the verification reads the segments of the activity log too.

use bytes::Bytes;

use crate::{
    ArchiveStore as _, AuditArchive, MemoryArchiveStore,
    archive_job::{
        activity_fixture::{ActivityFixture, OWNER},
        fixture::{OLD_DAYS, RefusingStore, TestResult, objects, one},
        limits::VERIFY_ACTIVITY_DAYS,
    },
};

async fn archived()
-> Result<(ActivityFixture, AuditArchive<MemoryArchiveStore>), Box<dyn std::error::Error>> {
    let fixture = ActivityFixture::new().await?;
    fixture.record(OWNER, 1, OLD_DAYS).await?;
    fixture.archive().await?.archive_feeds().await?;
    let archive = fixture.base.archive(fixture.stores.clone()).await?;
    Ok((fixture, archive))
}

async fn age_checks(fixture: &ActivityFixture, days: i32) -> TestResult {
    sqlx::query(
        "UPDATE baukit_audit_archive_objects \
         SET checked_at = checked_at - make_interval(days => $1)",
    )
    .bind(days)
    .execute(&fixture.base.pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_lost_or_changed_segment_of_the_activity_log_is_counted_until_it_is_back() -> TestResult {
    for changed in [None, Some(Bytes::from_static(b"other bytes"))] {
        let (fixture, archive) = archived().await?;
        assert_eq!(archive.verify_chains().await?.broken_activity, 0);
        let blocks = objects(&fixture.store).pop().ok_or("no object")?;
        let row: i64 = sqlx::query_scalar("SELECT length FROM baukit_audit_archive_objects")
            .fetch_one(&fixture.base.pool)
            .await?;
        let body = fixture
            .store
            .read_range(&blocks, 0..u64::try_from(row)?)
            .await?;
        match &changed {
            Some(other) => fixture.store.overwrite(&blocks, other.clone()),
            None => fixture.store.delete(&blocks).await?,
        }

        assert_eq!(archive.verify_chains().await?.broken_activity, 0);
        age_checks(&fixture, VERIFY_ACTIVITY_DAYS + 1).await?;
        assert_eq!(archive.verify_chains().await?.broken_activity, 1);

        fixture.store.overwrite(&blocks, body.bytes().clone());
        assert_eq!(archive.verify_chains().await?.broken_activity, 0);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_segment_that_cannot_be_read_keeps_its_last_result() -> TestResult {
    let (fixture, archive) = archived().await?;
    let blocks = objects(&fixture.store).pop().ok_or("no object")?;
    fixture.store.delete(&blocks).await?;
    assert_eq!(archive.verify_chains().await?.broken_activity, 1);

    let mut store = RefusingStore::default();
    store.inner = fixture.store.clone();
    store.silence(["/blocks".to_owned()]);
    let archive = fixture.base.archive(one(&store)).await?;
    let found = archive.verify_chains_since(jiff::Timestamp::now()).await?;

    assert!(found.error.is_some());
    assert_eq!(found.done.broken_activity, 1);
    Ok(())
}
