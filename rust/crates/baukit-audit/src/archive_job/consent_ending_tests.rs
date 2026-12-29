//! Docker-gated tests that no order of writers, runs and retention loses the end of an archived consent.

use std::num::NonZeroU32;

use super::*;
use crate::{
    AuditLog as _, ConsentChange, DataClass, MemoryArchiveStore, RetentionCursor, RetentionPolicy,
    TenantId,
    archive_job::{
        ArchiveStores,
        fixture::{Fixture, OLD_DAYS, TestResult, consent, erased, key, subject},
    },
    postgres::{append_to, finds_consents, has_archive},
};

const TENANT: &str = "tenant-a";
/// The shortest period that the archive accepts.
const SHORT_DAYS: i64 = 100;

fn one(store: &MemoryArchiveStore) -> ArchiveStores<MemoryArchiveStore> {
    ArchiveStores::One(store.clone())
}

fn short() -> Result<RetentionPolicy, AuditError> {
    RetentionPolicy::default().with_days(DataClass::Consent, SHORT_DAYS)
}

async fn archive(fixture: &Fixture, store: &MemoryArchiveStore) -> TestResult {
    fixture.archive(one(store)).await?.archive_chains().await?;
    Ok(())
}

/// What a version of the application writes that does not know the archive: the main chain only.
async fn erase_in_the_main_chain(fixture: &Fixture, days_ago: i64) -> TestResult {
    let mut transaction = fixture.pool.begin().await?;
    append_to(
        &mut transaction,
        &TenantId::new(TENANT)?,
        AuditChain::Main,
        &erased(1),
        fixture.days_ago(days_ago),
    )
    .await?;
    transaction.commit().await?;
    Ok(())
}

fn consent_objects(store: &MemoryArchiveStore) -> usize {
    let keys = store.keys();
    keys.iter()
        .filter(|key| key.as_str().ends_with("/consent"))
        .count()
}

async fn assert_the_consent_leaves(fixture: &Fixture, store: &MemoryArchiveStore) -> TestResult {
    archive(fixture, store).await?;
    fixture.pass_grace().await?;
    fixture.clean(one(store), &short()?).await?;
    assert_eq!(consent_objects(store), 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_by_an_older_version_ends_an_archived_consent() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    let granted = consent(ConsentChange::Granted, 1)?;
    fixture.append(TENANT, &granted, OLD_DAYS).await?;
    archive(&fixture, &store).await?;
    assert_eq!(consent_objects(&store), 1);

    erase_in_the_main_chain(&fixture, OLD_DAYS - 10).await?;

    let consents = key(TENANT, AuditChain::Consent)?;
    let end = Some(fixture.days_ago(OLD_DAYS - 10));
    assert_eq!(fixture.consent_end(&consents).await?, end);
    assert_the_consent_leaves(&fixture, &store).await
}

/// The erasure looks for consents while the first segment of their chain commits on another connection.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_that_misses_the_first_segment_ends_its_consents() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    let granted = consent(ConsentChange::Granted, 1)?;
    fixture.append(TENANT, &granted, OLD_DAYS).await?;
    let consents = key(TENANT, AuditChain::Consent)?;

    let mut erasure = fixture.pool.begin().await?;
    let archived = has_archive(&mut erasure, &consents.text()).await?;
    archive(&fixture, &store).await?;
    assert_eq!(fixture.rows(&consents).await?, []);
    let found = finds_consents(&mut erasure, &consents.tenant, subject(1), archived).await?;
    assert_eq!((archived, found), (false, false));
    append_to(
        &mut erasure,
        &consents.tenant,
        AuditChain::Main,
        &erased(1),
        fixture.days_ago(OLD_DAYS - 10),
    )
    .await?;
    erasure.commit().await?;

    let end = Some(fixture.days_ago(OLD_DAYS - 10));
    assert_eq!(fixture.consent_end(&consents).await?, end);
    assert_the_consent_leaves(&fixture, &store).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_repeated_erasure_ends_a_consent_once_and_spares_a_later_one() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    let granted = consent(ConsentChange::Granted, 1)?;
    fixture.append(TENANT, &granted, OLD_DAYS).await?;
    archive(&fixture, &store).await?;

    erase_in_the_main_chain(&fixture, OLD_DAYS - 5).await?;
    fixture.append(TENANT, &erased(1), OLD_DAYS - 6).await?;
    fixture.append(TENANT, &granted, OLD_DAYS - 10).await?;
    archive(&fixture, &store).await?;

    let ends: Vec<Option<SqlxTimestamp>> = sqlx::query_scalar(
        "SELECT ended_at FROM baukit_audit_archived_consents \
         WHERE tenant_id = $1 AND change = 'granted' ORDER BY seq",
    )
    .bind(AuditChain::Consent.key(&TenantId::new(TENANT)?))
    .fetch_all(&fixture.pool)
    .await?;
    let ends: Vec<_> = ends
        .into_iter()
        .map(|end| end.map(SqlxTimestamp::to_jiff))
        .collect();
    assert_eq!(ends, [Some(fixture.days_ago(OLD_DAYS - 5)), None]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_withdrawal_that_loses_its_payload_before_the_archive_ends_its_consent() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    let granted = consent(ConsentChange::Granted, 1)?;
    fixture.append(TENANT, &granted, OLD_DAYS).await?;
    archive(&fixture, &store).await?;
    let withdrawn = consent(ConsentChange::Withdrawn, 1)?;
    fixture.append(TENANT, &withdrawn, SHORT_DAYS + 2).await?;

    let consents = key(TENANT, AuditChain::Consent)?;
    let limit = NonZeroU32::new(100).ok_or("limit")?;
    let mut from = Some(RetentionCursor::START);
    while let Some(cursor) = from {
        let batch = fixture
            .log
            .retain_batch(&consents.tenant, &short()?, fixture.now, cursor, limit)
            .await?;
        from = batch.next;
    }
    let rows = fixture.rows(&consents).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].payload, None);

    let end = Some(fixture.days_ago(SHORT_DAYS + 2));
    assert_eq!(fixture.consent_end(&consents).await?, end);
    assert_the_consent_leaves(&fixture, &store).await
}
