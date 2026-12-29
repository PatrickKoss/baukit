//! Docker-gated tests of the verification of the archive.

use baukit_core::clock::SystemClock;

use super::*;
use crate::{
    ArchiveKey, DataClass, MemoryArchiveStore, RetentionPolicy,
    archive_job::{
        chain_run::{ChainOutcome, archive_batch},
        fixture::{Fixture, OLD_DAYS, TestResult, login, main_of},
    },
};

const INTACT: VerifiedArchives = VerifiedArchives {
    intact: 1,
    broken: 0,
};
const BROKEN: VerifiedArchives = VerifiedArchives {
    intact: 0,
    broken: 1,
};

fn one(store: &MemoryArchiveStore) -> ArchiveStores<MemoryArchiveStore> {
    ArchiveStores::One(store.clone())
}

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
    let mut keys = store.keys().into_iter();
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
    assert_eq!(store.keys(), []);
    assert_eq!(archive.verify_chains().await?, INTACT);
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
    let archive = fixture
        .archive(ArchiveStores::Two {
            first,
            second: second.clone(),
        })
        .await?;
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
