//! Docker-gated tests of the archive run for chains. Each one is named after what a run must not do.

use std::sync::atomic::Ordering;

use baukit_core::clock::SystemClock;
use bytes::Bytes;
use jiff::SignedDuration;
use jiff_sqlx::Timestamp as SqlxTimestamp;

use super::*;
use crate::{
    AuditLog as _, ConsentChange, DataClass, MemoryArchiveStore, RetentionPolicy,
    archive_job::{
        fixture::{
            Fixture, LyingStore, OLD_DAYS, TestResult, chain_of, consent, erased, key, login,
            main_of, purchase,
        },
        limits::BATCH_ROWS,
        service::AuditArchive,
    },
};

#[derive(Clone, Copy, Debug)]
enum Crash {
    AfterBegin,
    AfterRead,
    BetweenObjects,
    AfterWrite,
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_run_that_stops_after_any_step_loses_and_doubles_nothing() -> TestResult {
    let fixture = Fixture::new().await?;
    for (number, crash) in [
        Crash::AfterBegin,
        Crash::AfterRead,
        Crash::BetweenObjects,
        Crash::AfterWrite,
    ]
    .into_iter()
    .enumerate()
    {
        let tenant = format!("tenant-{number}");
        let all = fixture.mixed_chain(&tenant).await?;
        let key = main_of(&tenant)?;
        let store = MemoryArchiveStore::new();
        let stores = ArchiveStores::One(store.clone());

        let run = ChainRun::begin(&fixture.tables, &stores, &SystemClock, &key)
            .await?
            .ok_or("busy")?;
        assert_eq!(store.keys(), []);
        if !matches!(crash, Crash::AfterBegin) {
            let segment = run.read(BATCH_ROWS).await?.ok_or("nothing to archive")?;
            let objects = segment.encode()?;
            let written = match crash {
                Crash::AfterBegin | Crash::AfterRead => 0,
                Crash::BetweenObjects => 1,
                Crash::AfterWrite => objects.len(),
            };
            run.write(&objects[..written]).await?;
        }
        assert_eq!(
            fixture.assert_all_kept(&key, &store, &all).await?,
            0,
            "{crash:?}"
        );

        let next = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
        assert_eq!(next, ChainOutcome::Busy, "{crash:?}");

        fixture.pass_deadlines().await?;
        let next = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
        assert!(
            matches!(next, ChainOutcome::Stored(4)),
            "{crash:?}: {next:?}"
        );
        assert_eq!(
            fixture.assert_all_kept(&key, &store, &all).await?,
            4,
            "{crash:?}"
        );

        let next = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
        assert_eq!(next, ChainOutcome::Nothing, "{crash:?}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_run_does_not_delete_before_it_reads_every_object_back() -> TestResult {
    let fixture = Fixture::new().await?;
    let all = fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    let store = LyingStore {
        truncates: true,
        ..LyingStore::default()
    };
    let stores = ArchiveStores::One(store.clone());

    let failed = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await;
    assert!(
        matches!(failed, Err(AuditArchiveError::Archive(_))),
        "{failed:?}"
    );
    assert_eq!(fixture.rows(&key).await?, all);
    assert_eq!(fixture.statuses().await?, ["abandoned"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_name_that_is_taken_does_not_count_as_stored() -> TestResult {
    let fixture = Fixture::new().await?;
    let all = fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    let store = MemoryArchiveStore::new();
    let stores = ArchiveStores::One(store.clone());

    let run = ChainRun::begin(&fixture.tables, &stores, &SystemClock, &key)
        .await?
        .ok_or("busy")?;
    let segment = run.read(BATCH_ROWS).await?.ok_or("nothing to archive")?;
    let objects = segment.encode()?;
    store.overwrite(&objects[1].key, Bytes::from_static(b"other bytes"));
    let written = run.write(&objects).await;
    assert!(
        matches!(written, Err(AuditArchiveError::Archive(_))),
        "{written:?}"
    );
    assert_eq!(fixture.rows(&key).await?, all);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_store_that_loses_answers_still_gets_the_entries() -> TestResult {
    let fixture = Fixture::new().await?;
    let all = fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    let store = LyingStore {
        loses_answers: true,
        ..LyingStore::default()
    };
    let stores = ArchiveStores::One(store.clone());

    let done = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
    assert!(matches!(done, ChainOutcome::Stored(4)), "{done:?}");
    assert!(store.used.load(Ordering::SeqCst));
    assert_eq!(fixture.assert_all_kept(&key, &store, &all).await?, 4);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_object_that_lands_late_does_not_disturb_the_next_run() -> TestResult {
    let fixture = Fixture::new().await?;
    let all = fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    let store = MemoryArchiveStore::new();
    let stores = ArchiveStores::One(store.clone());

    store.delay_next_put();
    let failed = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await;
    assert!(failed.is_err());
    assert_eq!(fixture.rows(&key).await?, all);

    let done = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
    assert!(matches!(done, ChainOutcome::Stored(4)), "{done:?}");
    store.land_delayed_puts();
    assert_eq!(fixture.assert_all_kept(&key, &store, &all).await?, 4);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_run_that_lost_its_row_deletes_nothing() -> TestResult {
    let fixture = Fixture::new().await?;
    let all = fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    let store = MemoryArchiveStore::new();
    let stores = ArchiveStores::One(store.clone());

    let slow = ChainRun::begin(&fixture.tables, &stores, &SystemClock, &key)
        .await?
        .ok_or("busy")?;
    let segment = slow.read(BATCH_ROWS).await?.ok_or("nothing to archive")?;
    let objects = segment.encode()?;
    slow.write(&objects).await?;
    fixture.pass_deadlines().await?;
    let overdue = slow.commit(&segment, &objects).await;
    assert!(
        matches!(overdue, Err(AuditArchiveError::Overdue)),
        "{overdue:?}"
    );
    assert_eq!(fixture.rows(&key).await?, all);

    archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
    let late = slow.commit(&segment, &objects).await;
    assert!(matches!(late, Err(AuditArchiveError::Overdue)), "{late:?}");
    assert_eq!(fixture.assert_all_kept(&key, &store, &all).await?, 4);
    assert_eq!(fixture.statuses().await?, ["abandoned", "stored"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_run_deletes_only_the_rows_that_its_segment_holds() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    let store = MemoryArchiveStore::new();
    let stores = ArchiveStores::One(store.clone());

    let run = ChainRun::begin(&fixture.tables, &stores, &SystemClock, &key)
        .await?
        .ok_or("busy")?;
    let segment = run.read(BATCH_ROWS).await?.ok_or("nothing to archive")?;
    let objects = segment.encode()?;
    run.write(&objects).await?;
    fixture.append("tenant-a", &login(4), OLD_DAYS).await?;
    sqlx::query("UPDATE baukit_audit_entries SET payload = NULL WHERE seq = 2")
        .execute(&fixture.pool)
        .await?;
    let redacted = fixture.rows(&key).await?;

    assert_eq!(run.commit(&segment, &objects).await?, ChainOutcome::Changed);
    assert_eq!(fixture.rows(&key).await?, redacted);
    run.give_up().await?;

    let done = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
    assert!(matches!(done, ChainOutcome::Stored(4)), "{done:?}");
    assert_eq!(fixture.assert_all_kept(&key, &store, &redacted).await?, 4);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_long_chain_leaves_in_segments_of_a_week() -> TestResult {
    let fixture = Fixture::new().await?;
    for days_ago in [130, 125, 122, 110, 95, 94] {
        fixture.append("tenant-a", &login(1), days_ago).await?;
    }
    let key = main_of("tenant-a")?;
    let all = fixture.rows(&key).await?;
    let store = MemoryArchiveStore::new();
    let archive = fixture.archive(ArchiveStores::One(store.clone())).await?;

    let done = archive.archive_chains().await?;
    assert_eq!((done.segments, done.entries), (3, 4));
    assert_eq!(fixture.assert_all_kept(&key, &store, &all).await?, 4);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn billing_entries_leave_only_with_two_copies() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.append("tenant-a", &purchase()?, OLD_DAYS).await?;
    let key = key("tenant-a", AuditChain::Billing)?;
    let all = fixture.rows(&key).await?;
    let first = MemoryArchiveStore::new();

    let one = fixture.archive(ArchiveStores::One(first.clone())).await?;
    assert_eq!(one.archive_chains().await?.segments, 0);
    assert_eq!(fixture.rows(&key).await?, all);

    let unreachable = MemoryArchiveStore::new();
    unreachable.set_reachable(false);
    let two = fixture
        .archive(ArchiveStores::Two {
            first: first.clone(),
            second: unreachable,
        })
        .await?;
    assert!(two.archive_chains().await.is_err());
    assert_eq!(fixture.rows(&key).await?, all);

    let second = MemoryArchiveStore::new();
    let two = fixture
        .archive(ArchiveStores::Two {
            first: first.clone(),
            second: second.clone(),
        })
        .await?;
    assert_eq!(two.archive_chains().await?.segments, 1);
    assert_eq!(fixture.rows(&key).await?, []);
    assert_eq!(fixture.archived(&key, &first).await?, all);
    assert_eq!(fixture.archived(&key, &second).await?, all);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_same_store_twice_is_not_two_copies() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.append("tenant-a", &purchase()?, OLD_DAYS).await?;
    let key = key("tenant-a", AuditChain::Billing)?;
    let all = fixture.rows(&key).await?;
    let store = MemoryArchiveStore::new();
    let archive = fixture
        .archive(ArchiveStores::Two {
            first: store.clone(),
            second: store,
        })
        .await?;

    let refused = archive.archive_chains().await;
    assert!(
        matches!(refused, Err(AuditArchiveError::SameStore)),
        "{refused:?}"
    );
    assert_eq!(fixture.rows(&key).await?, all);
    assert_eq!(fixture.statuses().await?, ["abandoned"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_broken_chain_waits_and_does_not_stop_the_others() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.append("tenant-a", &login(1), OLD_DAYS + 1).await?;
    let good = fixture.mixed_chain("tenant-b").await?;
    fixture
        .unguarded(
            "baukit_audit_entries",
            "UPDATE baukit_audit_entries SET occurred_at = occurred_at - interval '1 hour' \
             WHERE tenant_id = 'tenant-a'",
        )
        .await?;
    let broken = fixture.rows(&main_of("tenant-a")?).await?;
    let store = MemoryArchiveStore::new();
    let archive = fixture.archive(ArchiveStores::One(store.clone())).await?;

    let done = archive.archive_chains().await?;
    assert_eq!((done.segments, done.held_back), (1, 1));
    assert_eq!(fixture.rows(&main_of("tenant-a")?).await?, broken);
    assert_eq!(
        fixture
            .assert_all_kept(&main_of("tenant-b")?, &store, &good)
            .await?,
        4
    );

    let again = archive.archive_chains().await?;
    assert_eq!((again.segments, again.held_back), (0, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_archive_without_its_migration_or_with_short_retention_does_not_open() -> TestResult {
    let fixture = Fixture::new().await?;
    let short = RetentionPolicy::default().with_days(DataClass::Security, 99)?;
    let stores = ArchiveStores::One(MemoryArchiveStore::new());
    let refused = AuditArchive::open(fixture.pool.clone(), stores.clone(), &short).await;
    assert!(matches!(
        refused,
        Err(AuditArchiveError::RetentionTooShort(_))
    ));

    sqlx::raw_sql("DROP TRIGGER baukit_audit_archive_anchor_guard ON baukit_audit_heads")
        .execute(&fixture.pool)
        .await?;
    let refused = fixture.archive(stores.clone()).await;
    assert!(matches!(
        refused,
        Err(AuditArchiveError::MissingMigration(_))
    ));

    sqlx::raw_sql(
        "DROP TRIGGER baukit_audit_archive_follow_head ON baukit_audit_heads; \
         DROP TABLE baukit_audit_archived_consents, baukit_audit_archive_objects, \
           baukit_audit_archive_segments, baukit_audit_archive_chains;",
    )
    .execute(&fixture.pool)
    .await?;
    let refused = fixture.archive(stores).await;
    assert!(matches!(
        refused,
        Err(AuditArchiveError::MissingMigration(_))
    ));

    fixture
        .append("tenant-a", &consent(ConsentChange::Granted, 1)?, 2)
        .await?;
    fixture.append("tenant-a", &erased(1), 1).await?;
    assert_eq!(
        fixture
            .rows(&key("tenant-a", AuditChain::Consent)?)
            .await?
            .len(),
        2
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_ends_a_consent_that_is_already_in_the_archive() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture
        .append("tenant-a", &consent(ConsentChange::Granted, 1)?, OLD_DAYS)
        .await?;
    let key = key("tenant-a", AuditChain::Consent)?;
    let archive = fixture
        .archive(ArchiveStores::One(MemoryArchiveStore::new()))
        .await?;
    assert_eq!(archive.archive_chains().await?.segments, 1);
    assert_eq!(fixture.rows(&key).await?, []);
    assert_eq!(fixture.consent_end(&key).await?, None);

    fixture.append("tenant-a", &erased(1), OLD_DAYS - 1).await?;
    assert_eq!(fixture.rows(&key).await?.len(), 1);
    archive.archive_chains().await?;
    assert_eq!(
        fixture.consent_end(&key).await?,
        Some(fixture.days_ago(OLD_DAYS - 1))
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_consent_and_its_end_in_one_segment_find_each_other() -> TestResult {
    let fixture = Fixture::new().await?;
    let steps = [
        (ConsentChange::Granted, OLD_DAYS),
        (ConsentChange::Withdrawn, OLD_DAYS - 2),
        (ConsentChange::Granted, OLD_DAYS - 3),
    ];
    for (change, days_ago) in steps {
        fixture
            .append("tenant-a", &consent(change, 1)?, days_ago)
            .await?;
    }
    let archive = fixture
        .archive(ArchiveStores::One(MemoryArchiveStore::new()))
        .await?;
    assert_eq!(archive.archive_chains().await?.segments, 1);

    let ends: Vec<Option<SqlxTimestamp>> =
        sqlx::query_scalar("SELECT ended_at FROM baukit_audit_archived_consents ORDER BY seq")
            .fetch_all(&fixture.pool)
            .await?;
    let ends: Vec<_> = ends
        .into_iter()
        .map(|end| end.map(SqlxTimestamp::to_jiff))
        .collect();
    let withdrawn = Some(fixture.days_ago(OLD_DAYS - 2));
    assert_eq!(ends, [withdrawn, withdrawn, None]);
    Ok(())
}

/// A consent of version 1 lies in the main chain, and the withdrawal in the consent chain.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_consent_of_version_1_ends_whichever_chain_leaves_first() -> TestResult {
    let fixture = Fixture::new().await?;
    let stores = ArchiveStores::One(MemoryArchiveStore::new());
    let orders = [
        ("ending-first", [AuditChain::Consent, AuditChain::Main]),
        ("consent-first", [AuditChain::Main, AuditChain::Consent]),
    ];
    for (tenant, order) in orders {
        let main = main_of(tenant)?;
        let granted = consent(ConsentChange::Granted, 1)?;
        let old = chain_of(&main, [(granted, 1, fixture.days_ago(OLD_DAYS))])?;
        assert_eq!(old[0].data_class, DataClass::Privacy);
        fixture.insert(&main, &old).await?;
        let withdrawn = consent(ConsentChange::Withdrawn, 1)?;
        fixture.append(tenant, &withdrawn, OLD_DAYS - 5).await?;
        for chain in order {
            let done = archive_batch(
                &fixture.tables,
                &stores,
                &SystemClock,
                &key(tenant, chain)?,
                BATCH_ROWS,
            )
            .await?;
            assert!(
                matches!(done, ChainOutcome::Stored(_)),
                "{tenant}: {done:?}"
            );
        }
        let end = fixture.days_ago(OLD_DAYS - 5);
        assert_eq!(fixture.consent_end(&main).await?, Some(end), "{tenant}");
    }
    Ok(())
}

/// Prints how long appends of a tenant wait while a run records its segment and deletes the entries.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn measure_how_long_a_batch_holds_the_chain() -> TestResult {
    let fixture = Fixture::new().await?;
    let stores = ArchiveStores::One(MemoryArchiveStore::new());
    let start = fixture.days_ago(OLD_DAYS);
    for rows in [1_000_i64, 5_000, 20_000, 50_000] {
        for consents in [false, true] {
            let key = main_of(&format!("tenant-{rows}-{consents}"))?;
            let mut events = Vec::new();
            for step in 0..rows {
                let event = if consents {
                    consent(
                        ConsentChange::Granted,
                        u128::from(step.unsigned_abs() % 1_000),
                    )?
                } else {
                    login(1)
                };
                events.push((event, 1, start + SignedDuration::from_secs(step)));
            }
            fixture.insert(&key, &chain_of(&key, events)?).await?;
            sqlx::query("VACUUM ANALYZE baukit_audit_entries")
                .execute(&fixture.pool)
                .await?;
            let run = ChainRun::begin(&fixture.tables, &stores, &SystemClock, &key)
                .await?
                .ok_or("busy")?;
            let segment = run.read(rows).await?.ok_or("nothing to archive")?;
            let objects = segment.encode()?;
            run.write(&objects).await?;
            let started = Instant::now();
            let done = run.commit(&segment, &objects).await?;
            let locked = started.elapsed();
            assert_eq!(done, ChainOutcome::Stored(rows.unsigned_abs()));
            println!("{rows} entries, consents {consents}: the last transaction took {locked:?}");
        }
    }
    Ok(())
}
