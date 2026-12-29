//! Docker-gated tests of the verification of the archive.

use baukit_core::clock::SystemClock;

use super::*;
use crate::{
    ArchiveKey, AuditEvent, DataClass, MemoryArchiveStore, RetentionPolicy,
    archive_job::{
        chain_run::{ChainOutcome, archive_batch},
        fixture::{Fixture, OLD_DAYS, SlowClock, TestResult, login, main_of, objects, one, two},
    },
};

const INTACT: VerifiedArchives = VerifiedArchives {
    intact: 1,
    broken: 0,
    out_of_reach: 0,
    unchecked: 0,
    unread: 0,
    broken_activity: 0,
    unfinished: false,
};
const BROKEN: VerifiedArchives = VerifiedArchives {
    intact: 0,
    broken: 1,
    out_of_reach: 0,
    unchecked: 0,
    unread: 0,
    broken_activity: 0,
    unfinished: false,
};

/// A chain with two archived segments and one entry row.
async fn archived(store: &MemoryArchiveStore) -> Result<Fixture, Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    for _ in 0..2 {
        let moved = archive_batch(&fixture.tables, &one(store), &SystemClock, &key, 2).await?;
        assert_eq!(moved, ChainOutcome::Stored(2));
    }
    Ok(fixture)
}

fn object(store: &MemoryArchiveStore, part: &str) -> Result<ArchiveKey, &'static str> {
    let mut keys = objects(store).into_iter();
    keys.find(|key| key.as_str().ends_with(part))
        .ok_or("no such object")
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_archive_is_intact_up_to_the_rows_also_when_payloads_expired() -> TestResult {
    let store = MemoryArchiveStore::new();
    let fixture = archived(&store).await?;
    let archive = fixture.archive(one(&store)).await?;
    assert_eq!(archive.verify_chains().await?, INTACT);

    fixture.pass_grace().await?;
    let mut policy = RetentionPolicy::default().with_days(DataClass::Security, 110)?;
    assert_eq!(fixture.clean(one(&store), &policy).await?.payloads, 2);
    assert_eq!(archive.verify_chains().await?, INTACT);

    policy = policy.with_days(DataClass::Privacy, 110)?;
    assert_eq!(fixture.clean(one(&store), &policy).await?.segments, 2);
    assert_eq!(objects(&store), []);
    assert_eq!(archive.verify_chains().await?, INTACT);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_archived_entry_of_version_3_verifies() -> TestResult {
    let store = MemoryArchiveStore::new();
    let fixture = Fixture::new().await?;
    let asks: AuditEvent = serde_json::from_value(serde_json::json!({
        "type": "api_token_created",
        "actor": {"kind": "system"},
        "subject": uuid::Uuid::from_u128(1),
        "token_id": uuid::Uuid::from_u128(4),
        "permissions": ["notes:delete"],
        "ask_first": ["notes:delete"],
    }))?;
    fixture.append("tenant-a", &asks, OLD_DAYS).await?;
    fixture.append("tenant-a", &login(1), 1).await?;
    let key = main_of("tenant-a")?;
    assert_eq!(fixture.rows(&key).await?[0].event_version, 3);
    let moved = archive_batch(&fixture.tables, &one(&store), &SystemClock, &key, 1).await?;
    assert_eq!(moved, ChainOutcome::Stored(1));

    let archive = fixture.archive(one(&store)).await?;
    assert_eq!(archive.verify_chains().await?, INTACT);
    let archived = fixture.archived(&key, &store).await?;
    assert_eq!(archived[0].event(), Some(asks));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_missing_object_breaks_only_its_own_chain() -> TestResult {
    for part in ["headers", "security"] {
        let store = MemoryArchiveStore::new();
        let fixture = archived(&store).await?;
        store.delete(&object(&store, part)?).await?;
        fixture.append("tenant-b", &login(1), OLD_DAYS).await?;
        let archive = fixture.archive(one(&store)).await?;
        archive.archive_chains().await?;

        let found = archive.verify_chains().await?;

        assert_eq!((found.intact, found.broken), (1, 1), "{part}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_changed_object_breaks_the_chain() -> TestResult {
    let store = MemoryArchiveStore::new();
    let fixture = archived(&store).await?;
    store.overwrite(&object(&store, "privacy")?, Bytes::from_static(b"{}"));

    let archive = fixture.archive(one(&store)).await?;

    assert_eq!(archive.verify_chains().await?, BROKEN);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_segment_without_its_row_leaves_a_gap() -> TestResult {
    for order in ["", "DESC"] {
        let store = MemoryArchiveStore::new();
        let fixture = archived(&store).await?;
        fixture
            .unguarded(
                "baukit_audit_archive_segments",
                &format!(
                    "DELETE FROM baukit_audit_archive_segments WHERE id = (SELECT id \
                     FROM baukit_audit_archive_segments ORDER BY first_seq {order} LIMIT 1)"
                ),
            )
            .await?;

        let archive = fixture.archive(one(&store)).await?;

        assert_eq!(archive.verify_chains().await?, BROKEN, "{order}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_second_copy_is_checked_too() -> TestResult {
    let fixture = Fixture::new().await?;
    let (first, second) = (MemoryArchiveStore::new(), MemoryArchiveStore::new());
    fixture.mixed_chain("tenant-a").await?;
    let archive = fixture.archive(two(&first, &second)).await?;
    archive.archive_chains().await?;
    assert_eq!(archive.verify_chains().await?, INTACT);

    second.delete(&object(&second, "headers")?).await?;

    assert_eq!(archive.verify_chains().await?, BROKEN);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_store_that_does_not_answer_is_no_broken_chain() -> TestResult {
    let store = MemoryArchiveStore::new();
    let fixture = archived(&store).await?;
    let archive = fixture.archive(one(&store)).await?;
    store.set_reachable(false);

    let failed = archive.verify_chains().await;

    assert!(matches!(
        failed,
        Err(AuditArchiveError::Archive(ArchiveError::Unavailable(_)))
    ));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_verification_goes_on_behind_the_last_segment_it_had_time_for() -> TestResult {
    let store = MemoryArchiveStore::new();
    let fixture = archived(&store).await?;
    let archive = fixture.archive(one(&store)).await?;
    let reads_one = || {
        archive
            .clone()
            .with_clock(SlowClock::new(VERIFY_TIME * 3 / 5))
    };

    let first = reads_one().verify_chains().await?;
    assert_eq!((first.unchecked, first.unfinished), (1, true));

    let id: uuid::Uuid = sqlx::query_scalar(
        "SELECT id FROM baukit_audit_archive_segments ORDER BY first_seq LIMIT 1",
    )
    .fetch_one(&fixture.pool)
    .await?;
    store
        .delete(&object(&store, &format!("{id}/headers"))?)
        .await?;
    assert_eq!(reads_one().verify_chains().await?, INTACT);

    assert_eq!(archive.verify_chains().await?, BROKEN);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_break_stays_counted_until_the_chain_is_read_again() -> TestResult {
    let store = MemoryArchiveStore::new();
    let fixture = archived(&store).await?;
    let archive = fixture.archive(one(&store)).await?;
    let start = Timestamp::now();
    let headers = object(&store, "headers")?;
    let length: i64 = sqlx::query_scalar(
        "SELECT length FROM baukit_audit_archive_objects WHERE part = 'headers' \
         AND strpos($1, segment::text) > 0",
    )
    .bind(headers.as_str())
    .fetch_one(&fixture.pool)
    .await?;
    let body = store
        .read_range(&headers, 0..u64::try_from(length)?)
        .await?;
    store.delete(&headers).await?;
    assert_eq!(archive.verify_chains_since(start).await?.done, BROKEN);

    store.put(&headers, body.bytes().clone()).await?;

    assert_eq!(archive.verify_chains_since(start).await?.done, BROKEN);
    assert_eq!(archive.verify_chains().await?, INTACT);
    Ok(())
}
