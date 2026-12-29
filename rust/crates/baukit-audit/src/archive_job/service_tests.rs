//! Docker-gated tests that one bad chain holds back only itself, in the archive and in the verification.

use super::*;
use crate::{
    MemoryArchiveStore,
    archive_job::fixture::{
        Fixture, OLD_DAYS, RefusingStore, TestResult, exported, login, main_of, objects, one,
        purchase, two,
    },
};

const BAD: &str = "tenant-bad";
const GOOD: &str = "tenant-good";

/// Of the two chains only the bad one has a payload object with the name `security`.
async fn one_bad_chain() -> Result<(Fixture, RefusingStore), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    fixture.append(BAD, &login(1), OLD_DAYS + 1).await?;
    fixture.append(GOOD, &exported(1), OLD_DAYS).await?;
    Ok((fixture, RefusingStore::default()))
}

async fn many_chains(fixture: &Fixture) -> TestResult {
    for number in 0..6 {
        let tenant = format!("tenant-{number}");
        fixture.append(&tenant, &login(1), OLD_DAYS).await?;
    }
    Ok(())
}

async fn count(fixture: &Fixture, sql: &'static str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(sql).fetch_one(&fixture.pool).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_store_error_of_one_chain_holds_back_only_that_chain() -> TestResult {
    let (fixture, store) = one_bad_chain().await?;
    store.silence(["/security".to_owned()]);
    let archive = fixture.archive(one(&store)).await?;

    let Partial { done, error } = archive.archive_chains_partly().await?;

    assert!(error.is_some_and(|error| error.is_store_failure()));
    assert_eq!((done.segments, done.held_back), (1, 1));
    assert_eq!(fixture.rows(&main_of(BAD)?).await?.len(), 1);
    assert_eq!(fixture.rows(&main_of(GOOD)?).await?, []);
    let again = archive.archive_chains().await?;
    assert_eq!((again.segments, again.held_back), (0, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_store_that_fails_for_every_chain_ends_the_call_early() -> TestResult {
    let fixture = Fixture::new().await?;
    many_chains(&fixture).await?;
    let store = RefusingStore::default();
    store.silence(["main/".to_owned()]);
    let archive = fixture.archive(one(&store)).await?;

    let Partial { done, error } = archive.archive_chains_partly().await?;
    assert!(error.is_some());
    assert_eq!((done.segments, done.held_back), (0, 3));

    store.silence([]);
    sqlx::query("UPDATE baukit_audit_archive_chains SET not_before = '-infinity'")
        .execute(&fixture.pool)
        .await?;
    assert_eq!(archive.archive_chains().await?.segments, 6);
    store.silence(["main/".to_owned()]);
    let before = store.unanswered();
    assert!(archive.verify_chains().await.is_err());
    assert_eq!(store.unanswered() - before, 3);
    let failed =
        "SELECT count(*) FROM baukit_audit_archive_chains WHERE read_failed_at IS NOT NULL";
    assert_eq!(count(&fixture, failed).await?, 3);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_chain_that_cannot_be_read_hides_neither_a_break_nor_the_other_chains() -> TestResult {
    let (fixture, store) = one_bad_chain().await?;
    let archive = fixture.archive(one(&store)).await?;
    archive.archive_chains().await?;
    let broken = objects(&store.inner)
        .into_iter()
        .find(|key| key.as_str().ends_with("/privacy"))
        .ok_or("no object")?;
    store.delete(&broken).await?;
    store.silence(["/security".to_owned()]);

    for _ in 0..2 {
        let Partial { done, error } = archive.verify_chains_since(Timestamp::now()).await?;
        assert!(error.is_some());
        assert_eq!((done.broken, done.unread, done.unchecked), (1, 1, 1));
    }

    store.silence([]);
    let found = archive.verify_chains().await?;
    assert_eq!((found.intact, found.broken, found.unread), (1, 1, 0));

    store.silence(["/headers".to_owned()]);
    let Partial { done, .. } = archive.verify_chains_since(Timestamp::now()).await?;
    assert_eq!((done.intact, done.broken, done.unread), (1, 1, 2));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_chain_key_that_names_no_tenant_stops_no_other_chain() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.append(GOOD, &login(1), OLD_DAYS).await?;
    sqlx::raw_sql(
        "INSERT INTO baukit_audit_heads (tenant_id, seq, hash, anchor_seq, anchor_prev_hash) \
         SELECT repeat('x', 125), 0, hash, 1, hash FROM baukit_audit_heads; \
         UPDATE baukit_audit_archive_chains SET oldest_at = now() - interval '200 days' \
         WHERE tenant_id LIKE 'xxx%'",
    )
    .execute(&fixture.pool)
    .await?;
    let archive = fixture.archive(one(&MemoryArchiveStore::new())).await?;

    let done = archive.archive_chains().await?;

    assert_eq!((done.segments, done.held_back), (1, 1));
    fixture
        .unguarded(
            "baukit_audit_archive_chains",
            "UPDATE baukit_audit_archive_chains SET first_seq = 1, first_prev_hash = \
             (SELECT first_prev_hash FROM baukit_audit_archive_chains WHERE first_seq = 1) \
             WHERE tenant_id LIKE 'xxx%'",
        )
        .await?;
    let Partial { done, error } = archive.verify_chains_since(Timestamp::now()).await?;
    assert!(error.is_some());
    assert_eq!((done.intact, done.unread), (1, 1));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_chain_that_begins_in_the_future_is_reported() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.append(BAD, &login(1), -2).await?;
    fixture.append(GOOD, &login(1), 0).await?;
    let archive = fixture.archive(one(&MemoryArchiveStore::new())).await?;

    assert_eq!(archive.archive_chains().await?.in_future, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_archived_billing_chain_still_counts_as_due_after_the_second_store_is_gone() -> TestResult
{
    let fixture = Fixture::new().await?;
    let (first, second) = (MemoryArchiveStore::new(), MemoryArchiveStore::new());
    fixture.append(GOOD, &purchase()?, OLD_DAYS).await?;
    let both = fixture.archive(two(&first, &second)).await?;
    assert_eq!(both.archive_chains().await?.segments, 1);
    let archive = fixture.archive(one(&first)).await?;
    assert_eq!(archive.oldest_due_age().await?, None);

    fixture.append(GOOD, &purchase()?, OLD_DAYS - 1).await?;

    assert_eq!(archive.archive_chains().await?.segments, 0);
    assert!(archive.oldest_due_age().await?.is_some());
    Ok(())
}
