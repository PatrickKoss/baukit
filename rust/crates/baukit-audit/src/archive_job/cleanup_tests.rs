//! Docker-gated tests of what leaves the archive, and when.

use std::num::NonZeroU32;

use baukit_core::clock::SystemClock;

use super::*;
use crate::{
    AuditChain, AuditLog as _, ConsentChange, MemoryArchiveStore, RetentionCursor, TenantId,
    archive_job::{
        activity_fixture::{ActivityFixture, OTHER, OWNER},
        chain_run::archive_batch,
        fixture::{
            Fixture, OLD_DAYS, RefusingStore, SlowClock, TestResult, chain_of, consent, erased,
            exported, key, login, main_of, named, objects, one, purchase, two,
        },
    },
};

/// Older than the period of [`short`].
const EXPIRED_DAYS: i64 = 115;
const SHORT_DAYS: i64 = 110;

/// `classes` go after 110 days, the others after their default period.
fn short(classes: &[DataClass]) -> Result<RetentionPolicy, crate::AuditError> {
    classes
        .iter()
        .try_fold(RetentionPolicy::default(), |policy, class| {
            policy.with_days(*class, SHORT_DAYS)
        })
}

fn numbers(removed: RemovedFromArchive) -> (u64, u64, u64, u64) {
    let RemovedFromArchive {
        payloads,
        segments,
        out_of_reach,
        refused,
        ..
    } = removed;
    (payloads, segments, out_of_reach, refused)
}

fn parts(store: &MemoryArchiveStore) -> Vec<String> {
    let mut parts: Vec<String> = objects(store)
        .iter()
        .filter_map(|key| Some(key.as_str().rsplit('/').next()?.to_owned()))
        .collect();
    parts.sort_unstable();
    parts
}

async fn purge(fixture: &Fixture, tenant: &str, policy: &RetentionPolicy) -> TestResult {
    let tenant = TenantId::new(tenant)?;
    let limit = NonZeroU32::new(100).ok_or("limit")?;
    let mut from = Some(RetentionCursor::START);
    while let Some(cursor) = from {
        let batch = fixture
            .log
            .retain_batch(&tenant, policy, fixture.now, cursor, limit)
            .await?;
        from = batch.next;
    }
    Ok(())
}

async fn archived_consents(fixture: &Fixture) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM baukit_audit_archived_consents")
        .fetch_one(&fixture.pool)
        .await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_class_outlives_another_one_in_the_same_segment() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    let all = fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    fixture.archive(one(&store)).await?.archive_chains().await?;
    fixture.pass_grace().await?;

    let removed = fixture
        .clean(one(&store), &short(&[DataClass::Security])?)
        .await?;

    assert_eq!((removed.payloads, removed.segments), (1, 0));
    assert_eq!(parts(&store), ["headers", "privacy"]);
    let kept = fixture.archived(&key, &store).await?;
    assert_eq!(kept.len(), 4);
    for (kept, before) in kept.iter().zip(&all) {
        let expected = before
            .payload
            .as_ref()
            .filter(|_| before.data_class != DataClass::Security);
        assert_eq!(kept.payload.as_ref(), expected);
        assert_eq!(kept.hash, before.hash);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_payload_stays_until_the_last_entry_of_its_class_expires() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    for (person, days) in [(1, 112), (2, 108), (3, 1)] {
        fixture.append("tenant-a", &login(person), days).await?;
    }
    fixture.archive(one(&store)).await?.archive_chains().await?;
    fixture.pass_grace().await?;

    let removed = fixture
        .clean(one(&store), &short(&[DataClass::Security])?)
        .await?;

    assert_eq!(removed.payloads, 0);
    assert_eq!(parts(&store), ["headers", "security"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_payload_of_an_active_consent_stays() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    let granted = consent(ConsentChange::Granted, 1)?;
    fixture.append("tenant-a", &granted, 1_900).await?;
    fixture.archive(one(&store)).await?.archive_chains().await?;
    fixture.pass_grace().await?;
    let policy = RetentionPolicy::default();

    assert_eq!(fixture.clean(one(&store), &policy).await?.payloads, 0);
    assert_eq!(parts(&store), ["consent", "headers"]);

    fixture.append("tenant-a", &erased(1), 1_200).await?;
    fixture.archive(one(&store)).await?.archive_chains().await?;
    fixture.pass_grace().await?;
    let removed = fixture.clean(one(&store), &policy).await?;

    assert!(removed.payloads >= 1, "{removed:?}");
    assert!(!parts(&store).contains(&"consent".to_owned()));
    assert_eq!(archived_consents(&fixture).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_ending_stays_while_a_consent_that_it_ends_is_an_entry_row() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    let main = main_of("tenant-a")?;
    let consents = key("tenant-a", AuditChain::Consent)?;
    for (chain, change, version, days) in [
        (&main, ConsentChange::Granted, 1, 1_300),
        (
            &consents,
            ConsentChange::Withdrawn,
            crate::EVENT_VERSION,
            1_200,
        ),
    ] {
        let entry = (consent(change, 1)?, version, fixture.days_ago(days));
        fixture.insert(chain, &chain_of(chain, [entry])?).await?;
    }
    sqlx::query(
        "UPDATE baukit_audit_archive_chains SET not_before = now() + interval '1 day' \
         WHERE tenant_id = 'tenant-a'",
    )
    .execute(&fixture.pool)
    .await?;
    let archive = fixture.archive(one(&store)).await?;
    assert_eq!(archive.archive_chains().await?.segments, 1);
    fixture.pass_grace().await?;
    let policy = RetentionPolicy::default();

    fixture.clean(one(&store), &policy).await?;
    assert_eq!(archived_consents(&fixture).await?, 1);

    let limit = NonZeroU32::new(100).ok_or("limit")?;
    fixture
        .log
        .retain_batch(
            &main.tenant,
            &policy,
            fixture.now,
            RetentionCursor::START,
            limit,
        )
        .await?;
    assert_eq!(fixture.rows(&main).await?[0].payload, None);

    fixture.clean(one(&store), &policy).await?;
    assert_eq!(archived_consents(&fixture).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_purge_leaves_the_rows_of_an_archived_chain_that_no_segment_holds() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    let key = main_of("tenant-a")?;
    fixture.append("tenant-a", &login(1), OLD_DAYS).await?;
    fixture.archive(one(&store)).await?.archive_chains().await?;
    fixture.append("tenant-a", &login(2), EXPIRED_DAYS).await?;
    fixture.append("tenant-b", &login(2), EXPIRED_DAYS).await?;
    let policy = short(&[DataClass::Security])?;

    purge(&fixture, "tenant-a", &policy).await?;
    purge(&fixture, "tenant-b", &policy).await?;

    let rows = fixture.rows(&key).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].payload, None);
    assert_eq!(fixture.rows(&main_of("tenant-b")?).await?, []);
    fixture.archive(one(&store)).await?.archive_chains().await?;
    assert_eq!(fixture.archived(&key, &store).await?.len(), 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_segments_of_a_chain_leave_from_the_front_only() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    let key = main_of("tenant-a")?;
    for (event, days) in [(exported(1), 200), (login(1), 150), (login(2), 130)] {
        fixture.append("tenant-a", &event, days).await?;
    }
    let archive = fixture.archive(one(&store)).await?;
    assert_eq!(archive.archive_chains().await?.segments, 3);
    fixture.pass_grace().await?;

    let security = short(&[DataClass::Security])?;
    let removed = fixture.clean(one(&store), &security).await?;
    assert_eq!((removed.payloads, removed.segments), (2, 0));
    assert_eq!(fixture.archived(&key, &store).await?.len(), 3);

    let both = short(&[DataClass::Security, DataClass::Privacy])?;
    let removed = fixture.clean(one(&store), &both).await?;
    assert_eq!((removed.payloads, removed.segments), (1, 3));
    assert_eq!(objects(&store), []);
    assert_eq!(fixture.statuses().await?, [] as [String; 0]);

    fixture.append("tenant-a", &login(3), OLD_DAYS).await?;
    archive.archive_chains().await?;
    let archived = fixture.archived(&key, &store).await?;
    let numbers: Vec<_> = archived.iter().map(|entry| entry.seq).collect();
    assert_eq!(numbers, [4]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_put_that_lands_late_is_still_removed() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    fixture.mixed_chain("tenant-a").await?;
    store.delay_next_put();
    let key = main_of("tenant-a")?;
    let failed = archive_batch(&fixture.tables, &one(&store), &SystemClock, &key, 100).await;
    assert!(failed.is_err(), "{failed:?}");
    let policy = RetentionPolicy::default();

    let removed = fixture.clean(one(&store), &policy).await?;
    assert_eq!(removed.segments, 0);
    assert_eq!(fixture.statuses().await?, ["abandoned"]);

    store.land_delayed_puts();
    assert_ne!(objects(&store), []);
    fixture.pass_grace().await?;
    let removed = fixture.clean(one(&store), &policy).await?;
    assert_eq!(removed.segments, 1);
    assert_eq!(objects(&store), []);
    assert_eq!(fixture.statuses().await?, [] as [String; 0]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_segment_keeps_its_payload_until_no_put_can_arrive() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    fixture.mixed_chain("tenant-a").await?;
    fixture.archive(one(&store)).await?.archive_chains().await?;
    let policy = short(&[DataClass::Security, DataClass::Privacy])?;

    let removed = fixture.clean(one(&store), &policy).await?;
    assert_eq!(removed, RemovedFromArchive::default());

    fixture.pass_grace().await?;
    let removed = fixture.clean(one(&store), &policy).await?;
    assert_eq!((removed.payloads, removed.segments), (2, 1));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_row_of_a_segment_stays_until_its_objects_are_gone() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = RefusingStore::default();
    fixture.mixed_chain("tenant-a").await?;
    fixture.archive(one(&store)).await?.archive_chains().await?;
    fixture.pass_grace().await?;
    sqlx::raw_sql(
        "UPDATE baukit_audit_archive_chains SET (first_seq, first_prev_hash) = ( \
           SELECT last_seq + 1, last_hash FROM baukit_audit_archive_segments) \
           WHERE first_seq IS NOT NULL; \
         UPDATE baukit_audit_archive_segments SET status = 'expiring'",
    )
    .execute(&fixture.pool)
    .await?;
    let policy = RetentionPolicy::default();

    store.refuse(["headers".to_owned()]);
    let removed = fixture.clean(one(&store), &policy).await?;
    assert_eq!(numbers(removed), (0, 0, 0, 1));
    assert_eq!(fixture.statuses().await?, ["expiring"]);

    store.refuse([]);
    assert_eq!(fixture.clean(one(&store), &policy).await?.segments, 1);
    assert_eq!(objects(&store.inner), []);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_run_that_crashed_is_given_up_when_no_entry_waits() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    fixture.append("tenant-a", &login(1), 1).await?;
    sqlx::query(
        "INSERT INTO baukit_audit_archive_segments (id, kind, tenant_id, status, stores, deadline) \
         VALUES (gen_random_uuid(), 'main', 'tenant-a', 'writing', '{first}', now() - interval '25 hours')",
    )
    .execute(&fixture.pool)
    .await?;

    let removed = fixture
        .clean(one(&store), &RetentionPolicy::default())
        .await?;

    assert_eq!(removed.segments, 1);
    assert_eq!(fixture.statuses().await?, [] as [String; 0]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn both_copies_go_and_a_segment_waits_for_a_missing_store() -> TestResult {
    let fixture = Fixture::new().await?;
    let (first, second) = (MemoryArchiveStore::new(), MemoryArchiveStore::new());
    let both = two(&first, &second);
    fixture.append("tenant-a", &purchase()?, 4_500).await?;
    let archive = fixture.archive(both.clone()).await?;
    archive.archive_chains().await?;
    fixture.pass_grace().await?;
    assert_eq!(parts(&second), ["billing", "headers"]);
    let policy = RetentionPolicy::default();

    let removed = fixture.clean(one(&first), &policy).await?;
    assert_eq!(numbers(removed), (0, 0, 1, 0));
    assert_eq!(parts(&first), ["billing", "headers"]);

    let removed = fixture.clean(both, &policy).await?;
    assert_eq!(numbers(removed), (1, 1, 0, 0));
    assert_eq!(
        (objects(&first), objects(&second)),
        (Vec::new(), Vec::new())
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn another_store_in_the_same_place_touches_nothing() -> TestResult {
    let fixture = Fixture::new().await?;
    let (old, new) = (MemoryArchiveStore::new(), MemoryArchiveStore::new());
    fixture.mixed_chain("tenant-a").await?;
    fixture.archive(one(&old)).await?.archive_chains().await?;
    fixture.pass_grace().await?;
    let policy = short(&[DataClass::Security, DataClass::Privacy])?;
    let (kept, statuses) = (objects(&old), fixture.statuses().await?);

    let other = ArchiveStores::One(named("other", new));
    let removed = fixture.clean(other.clone(), &policy).await?;

    assert_eq!(numbers(removed), (0, 0, 1, 0));
    assert_eq!((objects(&old), fixture.statuses().await?), (kept, statuses));
    let verified = fixture.archive(other).await?.verify_chains().await?;
    let (intact, broken) = (verified.intact, verified.broken);
    assert_eq!((intact, broken, verified.out_of_reach), (0, 0, 1));

    let removed = fixture.clean(one(&old), &policy).await?;
    assert_eq!(numbers(removed), (2, 1, 0, 0));
    assert_eq!(objects(&old), []);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn two_stores_that_change_places_keep_their_segments() -> TestResult {
    let fixture = Fixture::new().await?;
    let (first, second) = (MemoryArchiveStore::new(), MemoryArchiveStore::new());
    fixture.mixed_chain("tenant-a").await?;
    fixture.archive(one(&first)).await?.archive_chains().await?;
    fixture.pass_grace().await?;
    let swapped = ArchiveStores::Two {
        first: named("second", second),
        second: named("first", first.clone()),
    };

    let verified = fixture
        .archive(swapped.clone())
        .await?
        .verify_chains()
        .await?;
    let (intact, broken) = (verified.intact, verified.broken);
    assert_eq!((intact, broken, verified.out_of_reach), (1, 0, 0));

    let policy = short(&[DataClass::Security, DataClass::Privacy])?;
    let removed = fixture.clean(swapped, &policy).await?;
    assert_eq!(numbers(removed), (2, 1, 0, 0));
    assert_eq!(objects(&first), []);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_refused_delete_keeps_its_own_row_only_and_breaks_no_chain() -> TestResult {
    let fixture = Fixture::new().await?;
    let (first, second) = (RefusingStore::default(), RefusingStore::default());
    let stores = two(&first, &second);
    for tenant in ["tenant-a", "tenant-b"] {
        fixture.append(tenant, &login(1), OLD_DAYS).await?;
        fixture.append(tenant, &exported(1), OLD_DAYS).await?;
    }
    let archive = fixture.archive(stores.clone()).await?;
    assert_eq!(archive.archive_chains().await?.segments, 2);
    fixture.pass_grace().await?;
    let refused: uuid::Uuid = sqlx::query_scalar(
        "SELECT id FROM baukit_audit_archive_segments WHERE tenant_id = 'tenant-a'",
    )
    .fetch_one(&fixture.pool)
    .await?;
    second.refuse([refused.to_string()]);
    let security = short(&[DataClass::Security])?;

    let removed = fixture.clean(stores.clone(), &security).await?;

    assert_eq!(numbers(removed), (1, 0, 0, 1));
    assert!(!removed.unfinished);
    let held = |store: &RefusingStore| {
        let keys = store.inner.keys();
        keys.iter()
            .filter(|key| key.as_str().ends_with("security"))
            .count()
    };
    assert_eq!((held(&first), held(&second)), (0, 1));
    let verified = archive.verify_chains().await?;
    assert_eq!((verified.intact, verified.broken), (2, 0));

    second.refuse([]);
    let removed = fixture.clean(stores, &security).await?;
    assert_eq!(numbers(removed), (1, 0, 0, 0));
    assert_eq!(held(&second), 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_crash_between_an_object_and_its_row_breaks_no_chain() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    fixture.mixed_chain("tenant-a").await?;
    let archive = fixture.archive(one(&store)).await?;
    archive.archive_chains().await?;
    fixture.pass_grace().await?;
    let policy = short(&[DataClass::Security])?;
    let stores = one(&store);
    let tables = CleanupTables::new(fixture.pool.clone());

    let cutoff = policy.cutoff(DataClass::Security, fixture.now).to_sqlx();
    let marked = tables
        .mark_expired_payloads(DataClass::Security, cutoff, &stores.ids())
        .await?;
    let removal = marked.first().ok_or("nothing expired")?;
    let part = SegmentPart::Payloads(DataClass::Security);
    stores
        .delete(removal.kind, removal.segment, part, &removal.stores)
        .await?;

    let verified = archive.verify_chains().await?;
    assert_eq!((verified.intact, verified.broken), (1, 0));

    let removed = fixture.clean(stores, &policy).await?;
    assert_eq!(numbers(removed), (1, 0, 0, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_cleanup_without_time_left_says_that_it_is_unfinished() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    fixture.mixed_chain("tenant-a").await?;
    fixture.archive(one(&store)).await?.archive_chains().await?;
    fixture.pass_grace().await?;
    let policy = short(&[DataClass::Security, DataClass::Privacy])?;
    let archive = crate::AuditArchive::open(fixture.pool.clone(), one(&store), &policy).await?;

    let slow = archive.with_clock(SlowClock::new(REMOVAL_TIME));
    let removed = slow.remove_expired().await?;

    assert_eq!((removed.payloads, removed.unfinished), (0, true));
    let removed = fixture.clean(one(&store), &policy).await?;
    assert_eq!(
        (removed.payloads, removed.segments, removed.unfinished),
        (2, 1, false)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_segment_of_the_activity_log_goes_after_its_last_entry_expired() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.record(OWNER, 1, 399).await?;
    fixture.record(OTHER, 1, 395).await?;
    fixture.archive().await?.archive_feeds().await?;
    fixture.base.pass_grace().await?;
    let policy = RetentionPolicy::default();

    let removed = fixture.base.clean(one(&fixture.store), &policy).await?;
    assert_eq!(removed.segments, 0);
    assert_eq!(fixture.feed(OTHER).await?.len(), 1);

    fixture
        .base
        .unguarded(
            "baukit_audit_archive_segments",
            "UPDATE baukit_audit_archive_segments SET last_at = now() - interval '401 days'",
        )
        .await?;
    let removed = fixture.base.clean(one(&fixture.store), &policy).await?;
    assert_eq!(removed.segments, 1);
    assert_eq!(objects(&fixture.store), []);
    assert_eq!(fixture.number_of("baukit_activity_blocks").await?, 0);
    Ok(())
}

/// Every call has time for one delete of a payload and one of a segment.
async fn clean_briefly(
    fixture: &Fixture,
    store: &RefusingStore,
    policy: &RetentionPolicy,
) -> Result<RemovedFromArchive, AuditArchiveError> {
    crate::AuditArchive::open(fixture.pool.clone(), one(store), policy)
        .await?
        .with_clock(SlowClock::new(REMOVAL_TIME * 3 / 5))
        .remove_expired()
        .await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_refused_object_does_not_keep_another_class_waiting() -> TestResult {
    for refused in ["security", "privacy"] {
        let fixture = Fixture::new().await?;
        let store = RefusingStore::default();
        fixture.mixed_chain("tenant-a").await?;
        fixture.archive(one(&store)).await?.archive_chains().await?;
        fixture.pass_grace().await?;
        store.refuse([refused.to_owned()]);
        let policy = short(&[DataClass::Security, DataClass::Privacy])?;

        for _ in 0..64 {
            clean_briefly(&fixture, &store, &policy).await?;
        }

        assert_eq!(parts(&store.inner), ["headers", refused]);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_refused_segment_does_not_keep_the_others_waiting() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = RefusingStore::default();
    let refused = uuid::Uuid::from_u128(1);
    for (tenant, segment, hours) in [
        ("tenant-a", refused, 50),
        ("tenant-b", uuid::Uuid::from_u128(2), 25),
    ] {
        fixture.append(tenant, &login(1), 1).await?;
        sqlx::query(
            "INSERT INTO baukit_audit_archive_segments (id, kind, tenant_id, status, stores, deadline) \
             VALUES ($1, 'main', $2, 'writing', '{first}', now() - make_interval(hours => $3))",
        )
        .bind(segment)
        .bind(tenant)
        .bind(hours)
        .execute(&fixture.pool)
        .await?;
    }
    store.refuse([refused.to_string()]);

    for _ in 0..64 {
        clean_briefly(&fixture, &store, &RetentionPolicy::default()).await?;
    }

    let left: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT id FROM baukit_audit_archive_segments")
        .fetch_all(&fixture.pool)
        .await?;
    assert_eq!(left, [refused]);
    Ok(())
}

/// Lets the runs end long before the payloads expire.
async fn pass_a_month(fixture: &Fixture) -> TestResult {
    fixture
        .unguarded(
            "baukit_audit_archive_segments",
            "UPDATE baukit_audit_archive_segments SET deadline = now() - interval '30 days'",
        )
        .await
}

fn days(seconds: f64) -> f64 {
    seconds / 86_400.0
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_expired_object_that_stays_is_measured_until_it_is_gone() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = RefusingStore::default();
    fixture.append("tenant-a", &login(1), EXPIRED_DAYS).await?;
    fixture.archive(one(&store)).await?.archive_chains().await?;
    pass_a_month(&fixture).await?;
    let policy = short(&[DataClass::Security])?;
    let held = async |stores| -> Result<f64, AuditArchiveError> {
        crate::AuditArchive::open(fixture.pool.clone(), stores, &policy)
            .await?
            .oldest_held_age()
            .await
    };

    store.refuse(["security".to_owned()]);
    assert_eq!(fixture.clean(one(&store), &policy).await?.refused, 1);
    let age = days(held(one(&store)).await?);
    assert!((4.9..5.1).contains(&age), "{age}");
    let elsewhere = ArchiveStores::One(named("other", RefusingStore::default()));
    let age = days(held(elsewhere).await?);
    assert!((4.9..5.1).contains(&age), "{age}");

    store.refuse([]);
    fixture.clean(one(&store), &policy).await?;
    let age = held(one(&store)).await?;
    assert!(age.abs() < f64::EPSILON, "{age}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_consent_without_its_row_keeps_the_payload() -> TestResult {
    let fixture = Fixture::new().await?;
    let store = MemoryArchiveStore::new();
    let granted = consent(ConsentChange::Granted, 1)?;
    fixture.append("tenant-a", &granted, 1_900).await?;
    fixture.archive(one(&store)).await?.archive_chains().await?;
    fixture.pass_grace().await?;
    sqlx::query("DELETE FROM baukit_audit_archived_consents")
        .execute(&fixture.pool)
        .await?;

    let removed = fixture
        .clean(one(&store), &RetentionPolicy::default())
        .await?;

    assert_eq!((removed.payloads, removed.unknown_consents), (0, 1));
    assert_eq!(parts(&store), ["consent", "headers"]);
    Ok(())
}
