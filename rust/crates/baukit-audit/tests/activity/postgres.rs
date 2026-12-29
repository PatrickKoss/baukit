//! Docker-gated tests of the PostgreSQL adapter.
use std::{num::NonZeroU32, time::Duration};

use baukit_audit::{
    ACTIVITY_RETENTION, ActivityActor, ActivityDecision, ActivityError, ActivityLog as _,
    FeedOwner, NewActivity, PostgresActivityLog, RecordedActor, TransactionalActivityLog as _, Via,
    ViaFilter, activity_purges,
};
use baukit_core::pagination::PageParams;
use jiff::SignedDuration;
use jiff_sqlx::ToSqlx as _;
use sqlx::PgPool;
use tokio::time::timeout;
use uuid::Uuid;

use super::support::{
    Note, TestError, account, after, counts, entries, everything, fixture, note, start,
};

const WRITERS: usize = 8;
const EDITS_PER_WRITER: usize = 25;
const STILL_WAITING: Duration = Duration::from_millis(300);
const NOT_BLOCKED: Duration = Duration::from_secs(10);

async fn rows(pool: &PgPool, table: &'static str) -> Result<i64, sqlx::Error> {
    let count = match table {
        "feeds" => "SELECT count(*) FROM baukit_activity_feeds",
        _ => "SELECT count(*) FROM baukit_activity_entries",
    };
    sqlx::query_scalar(count).fetch_one(pool).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_second_owner_sees_nothing() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let log = PostgresActivityLog::new(pool);
    let (first, second) = (account(1), account(2));
    log.record(note(first, Note::Deleted, 7), start()).await?;

    let same_filters = everything()?
        .with_via(ViaFilter::Credential(Uuid::from_u128(500)))
        .with_target_id(Uuid::from_u128(7));
    for owner in [second, FeedOwner::Organization(Uuid::from_u128(1))] {
        for filter in [&everything()?, &same_filters] {
            let page = log.list(owner, filter, &PageParams::default()).await?;
            assert_eq!(page.items, []);
        }
    }
    assert_eq!(entries(&log, first).await?.len(), 1);

    log.record(note(second, Note::Deleted, 8), start()).await?;
    assert!(
        !log.forget(FeedOwner::Organization(Uuid::from_u128(1)))
            .await?
    );
    assert!(log.forget(second).await?);
    assert_eq!(entries(&log, first).await?.len(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_entry_commits_and_rolls_back_with_the_change() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let log = PostgresActivityLog::new(pool.clone());
    let mut transaction = pool.begin().await?;
    log.record_in(
        &mut transaction,
        note(account(1), Note::Deleted, 7),
        start(),
    )
    .await?;
    transaction.rollback().await?;

    assert_eq!(rows(&pool, "feeds").await?, 0);
    assert_eq!(rows(&pool, "entries").await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_removes_every_row_of_the_account() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let log = PostgresActivityLog::new(pool.clone());
    let member = Uuid::from_u128(1);
    let organization = FeedOwner::Organization(Uuid::from_u128(9));
    for target in 1..=5 {
        log.record(note(account(1), Note::Deleted, target), start())
            .await?;
    }
    let by_member = NewActivity {
        actor: ActivityActor::Member(member),
        ..note(organization, Note::Deleted, 6)
    };
    log.record(by_member, start()).await?;

    let mut transaction = pool.begin().await?;
    assert!(log.forget_in(&mut transaction, account(1)).await?);
    transaction.commit().await?;

    assert_eq!(entries(&log, account(1)).await?, []);
    assert_eq!(rows(&pool, "feeds").await?, 1);
    assert_eq!(rows(&pool, "entries").await?, 1);
    let left = entries(&log, organization).await?;
    let actors: Vec<_> = left.iter().map(|entry| entry.actor).collect();
    assert_eq!(actors, [RecordedActor::FormerMember]);
    let names_the_account: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM baukit_activity_entries e WHERE position($1 IN e::text) > 0",
    )
    .bind(member.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(names_the_account, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn repeated_edits_count_in_one_entry_for_ten_minutes() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let log = PostgresActivityLog::new(pool);
    let owner = account(1);
    let edit = note(owner, Note::Updated, 7);
    let minutes = |count| after(SignedDuration::from_mins(count));
    for at in [minutes(0), minutes(5), minutes(10)] {
        log.record(edit, at).await?;
    }
    assert_eq!(counts(&entries(&log, owner).await?), [("note.updated", 3)]);

    log.record(edit, minutes(11)).await?;
    assert_eq!(
        counts(&entries(&log, owner).await?),
        [("note.updated", 1), ("note.updated", 3)]
    );

    let through_a_session = NewActivity {
        via: Via::Session,
        ..edit
    };
    log.record(through_a_session, minutes(12)).await?;
    log.record(note(owner, Note::Updated, 8), minutes(13))
        .await?;
    for minute in [14, 15] {
        log.record(note(owner, Note::Deleted, 7), minutes(minute))
            .await?;
    }
    let import = NewActivity {
        target: None,
        count: NonZeroU32::new(3).ok_or("zero")?,
        ..note(owner, Note::Imported, 0)
    };
    log.record(import, minutes(16)).await?;
    assert_eq!(
        counts(&entries(&log, owner).await?),
        [
            ("note.imported", 3),
            ("note.deleted", 1),
            ("note.deleted", 1),
            ("note.updated", 1),
            ("note.updated", 1),
            ("note.updated", 1),
            ("note.updated", 3),
        ]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_repeat_waits_for_the_first_writer_and_other_objects_do_not() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let log = PostgresActivityLog::new(pool.clone());
    let owner = account(1);
    log.record(note(owner, Note::Updated, 1), start()).await?;

    for commits in [true, false] {
        let target = if commits { 7 } else { 8 };
        let edit = note(owner, Note::Updated, target);
        let mut first = pool.begin().await?;
        log.record_in(&mut first, edit, start()).await?;

        let mut second = tokio::spawn({
            let log = log.clone();
            async move { log.record(edit, start()).await }
        });
        assert!(timeout(STILL_WAITING, &mut second).await.is_err());
        timeout(
            NOT_BLOCKED,
            log.record(note(owner, Note::Updated, 1), start()),
        )
        .await??;

        if commits {
            first.commit().await?;
        } else {
            first.rollback().await?;
        }
        timeout(NOT_BLOCKED, second).await???;
        let filter = everything()?.with_target_id(Uuid::from_u128(target));
        let page = log.list(owner, &filter, &PageParams::default()).await?;
        let expected = if commits { 2 } else { 1 };
        assert_eq!(counts(&page.items), [("note.updated", expected)]);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn writers_at_once_leave_one_entry_with_every_edit() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let log = PostgresActivityLog::new(pool);
    let owner = account(1);
    let writers: Vec<_> = (0..WRITERS)
        .map(|_| {
            let log = log.clone();
            tokio::spawn(async move {
                for _ in 0..EDITS_PER_WRITER {
                    log.record(note(owner, Note::Updated, 7), start()).await?;
                }
                Ok::<_, ActivityError>(())
            })
        })
        .collect();
    for writer in writers {
        writer.await??;
    }

    let edits = u64::try_from(WRITERS * EDITS_PER_WRITER)?;
    assert_eq!(
        counts(&entries(&log, owner).await?),
        [("note.updated", edits)]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_purge_deletes_entries_after_400_days_in_batches() -> Result<(), TestError> {
    let (container, pool) = fixture().await?;
    let nested_loops = baukit_test::nested_loop_connect_options(container.connection_url())?;
    let log = PostgresActivityLog::new(PgPool::connect_with(nested_loops).await?);
    let day = SignedDuration::from_hours(24);
    for owner in [account(1), account(2)] {
        for target in 1..=3 {
            log.record(note(owner, Note::Deleted, target), start())
                .await?;
        }
        log.record(note(owner, Note::Deleted, 4), after(day))
            .await?;
    }
    let limit = NonZeroU32::new(4).ok_or("zero")?;

    assert_eq!(
        log.delete_expired(after(ACTIVITY_RETENTION), limit).await?,
        0
    );
    let now = after(ACTIVITY_RETENTION + SignedDuration::from_secs(1));
    assert_eq!(log.delete_expired(now, limit).await?, 4);
    let purges = activity_purges(log.clone());
    assert_eq!(
        purges.tables().collect::<Vec<_>>(),
        ["baukit_activity_entries"]
    );
    for purge in purges.as_slice() {
        let batch = purge.batch(now).await?;
        assert_eq!((batch.deleted, batch.more), (2, false));
    }
    assert_eq!(rows(&pool, "entries").await?, 2);
    Ok(())
}

/// The statement of a release that does not know the decision columns.
const ENTRY_OF_AN_OLDER_RELEASE: &str = "INSERT INTO baukit_activity_entries \
     (feed, id, occurred_at, action, outcome, actor_kind, actor_feed, via, via_id, target_kind, \
      target_id, item_count) \
     SELECT feed, gen_random_uuid(), $1, 'note.deleted', 'succeeded', 'self', NULL, 'session', NULL, \
            'note', NULL, 1 \
     FROM baukit_activity_feeds";

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_answer_of_the_owner_is_stored_whole_or_not_at_all() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let log = PostgresActivityLog::new(pool.clone());
    let decision = Some(ActivityDecision::Approved(Uuid::from_u128(50)));
    let approved = NewActivity {
        decision,
        ..note(account(1), Note::Deleted, 7)
    };
    log.record(approved, start()).await?;
    assert_eq!(entries(&log, account(1)).await?[0].decision, decision);

    sqlx::query(ENTRY_OF_AN_OLDER_RELEASE)
        .bind(start().to_sqlx())
        .execute(&pool)
        .await?;
    assert_eq!(rows(&pool, "entries").await?, 2);
    for broken in [
        "UPDATE baukit_activity_entries SET decision = NULL WHERE decision IS NOT NULL",
        "UPDATE baukit_activity_entries SET decision = 'maybe' WHERE decision IS NOT NULL",
    ] {
        let code = sqlx::query(broken)
            .execute(&pool)
            .await
            .err()
            .and_then(|error| error.into_database_error())
            .and_then(|error| error.constraint().map(str::to_owned));
        assert_eq!(
            code.as_deref(),
            Some("baukit_activity_entries_decision_check")
        );
    }
    Ok(())
}
