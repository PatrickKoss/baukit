//! Docker-gated tests of the archive run for the activity log. Each one is named after what a run must not do.

use jiff_sqlx::ToSqlx as _;

use super::*;
use crate::{
    ActivityActor, ActivityDecision, ActivityEntry, ActivityLog as _, FeedOwner,
    MemoryArchiveStore, NewActivity, Outcome, RecordedActor, Via,
    archive_job::{
        ArchivedActivity, ArchivedActor, ArchivedFeeds,
        activity_fixture::{
            ActivityFixture, Edited, OTHER, OWNER, everything, ring_of, targets_in, whole_feed,
        },
        activity_service::ActivityArchive,
        fixture::{Fixture, OLD_DAYS, TestResult, objects, one, two},
        limits::BATCH_ROWS,
        open_activity_block,
    },
};

#[derive(Clone, Copy, Debug)]
enum CrashAfter {
    Begin,
    Keys,
    Write,
}

fn targets(entries: &[ActivityEntry]) -> Vec<u128> {
    entries
        .iter()
        .filter_map(|entry| Some(entry.target_id?.as_u128()))
        .collect()
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_run_that_stops_after_any_step_loses_and_doubles_nothing() -> TestResult {
    for crash in [CrashAfter::Begin, CrashAfter::Keys, CrashAfter::Write] {
        let fixture = ActivityFixture::new().await?;
        for (target, days) in [(1, OLD_DAYS), (2, OLD_DAYS - 1), (3, 1)] {
            fixture.record(OWNER, target, days).await?;
            fixture.record(OTHER, target, days).await?;
        }
        let before = fixture.feed(OWNER).await?;
        assert_eq!(targets(&before), [3, 2, 1]);
        let start = fixture.tables.oldest_due(&[]).await?.ok_or("nothing due")?;

        let run = fixture.begin().await?;
        assert_eq!(objects(&fixture.store), []);
        if !matches!(crash, CrashAfter::Begin) {
            let mut feeds = fixture.tables.read(start, BATCH_ROWS, &[]).await?.feeds;
            let sealed = run
                .seal(&mut feeds, &mut Vec::new())
                .await?
                .ok_or("no feed")?;
            if matches!(crash, CrashAfter::Write) {
                run.write(&sealed).await?;
            }
        }
        assert_eq!(fixture.feed(OWNER).await?, before, "{crash:?}");
        assert_eq!(fixture.hot().await?, 6, "{crash:?}");

        let archive = fixture.archive().await?;
        let busy = archive.archive_feeds().await?;
        assert_eq!(busy.segments, 0, "{crash:?}");

        fixture.base.pass_deadlines().await?;
        let done = archive.archive_feeds().await?;
        assert_eq!((done.segments, done.entries), (1, 4), "{crash:?}");
        assert_eq!(fixture.hot().await?, 2, "{crash:?}");
        assert_eq!(fixture.feed(OWNER).await?, before, "{crash:?}");

        assert_eq!(archive.archive_feeds().await?, ArchivedFeeds::default());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_repeat_between_the_read_and_the_delete_is_not_lost() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.record(OWNER, 1, OLD_DAYS).await?;
    let start = fixture.tables.oldest_due(&[]).await?.ok_or("nothing due")?;
    let mut feeds = fixture.tables.read(start, BATCH_ROWS, &[]).await?.feeds;
    let run = fixture.begin().await?;
    let sealed = run
        .seal(&mut feeds, &mut Vec::new())
        .await?
        .ok_or("no feed")?;
    run.write(&sealed).await?;

    fixture.record(OWNER, 1, OLD_DAYS).await?;
    let outcome = run.commit(&sealed, &feeds).await?;

    assert_eq!(outcome, FeedsOutcome::Changed);
    assert_eq!(fixture.number_of("baukit_activity_blocks").await?, 0);
    fixture.base.pass_deadlines().await?;
    fixture.archive().await?.archive_feeds().await?;
    let feed = fixture.feed(OWNER).await?;
    assert_eq!(
        feed.iter()
            .map(|entry| entry.count.get())
            .collect::<Vec<_>>(),
        [2]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_entry_that_came_after_the_read_is_not_deleted_with_its_days() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.record(OWNER, 1, OLD_DAYS).await?;
    let start = fixture.tables.oldest_due(&[]).await?.ok_or("nothing due")?;
    let mut feeds = fixture.tables.read(start, BATCH_ROWS, &[]).await?.feeds;
    let run = fixture.begin().await?;
    let sealed = run
        .seal(&mut feeds, &mut Vec::new())
        .await?
        .ok_or("no feed")?;
    run.write(&sealed).await?;

    fixture.record(OWNER, 2, OLD_DAYS).await?;
    assert_eq!(run.commit(&sealed, &feeds).await?, FeedsOutcome::Stored(1));

    assert_eq!(fixture.hot().await?, 1);
    let mut kept = targets(&fixture.feed(OWNER).await?);
    kept.sort_unstable();
    assert_eq!(kept, [1, 2]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_account_that_is_erased_during_the_run_leaves_nothing_readable() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.record(OWNER, 1, OLD_DAYS).await?;
    fixture.record(OTHER, 1, OLD_DAYS).await?;
    let erased = fixture.tables.feed_of(OWNER).await?.ok_or("no feed")?;
    let start = fixture.tables.oldest_due(&[]).await?.ok_or("nothing due")?;
    let mut feeds = fixture.tables.read(start, BATCH_ROWS, &[]).await?.feeds;
    let run = fixture.begin().await?;
    let sealed = run
        .seal(&mut feeds, &mut Vec::new())
        .await?
        .ok_or("no feed")?;
    run.write(&sealed).await?;

    fixture.log.forget(OWNER).await?;
    assert_eq!(run.commit(&sealed, &feeds).await?, FeedsOutcome::Stored(1));

    assert_eq!(fixture.number_of("baukit_activity_blocks").await?, 1);
    assert!(fixture.keys.load(&[erased]).await?.keys.is_empty());
    assert_eq!(fixture.feed(OWNER).await?, []);
    assert_eq!(targets(&fixture.feed(OTHER).await?), [1]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_run_makes_no_new_key_for_an_erased_feed() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.record(OWNER, 1, OLD_DAYS).await?;
    let start = fixture.tables.oldest_due(&[]).await?.ok_or("nothing due")?;
    let mut feeds = fixture.tables.read(start, BATCH_ROWS, &[]).await?.feeds;
    fixture.log.forget(OWNER).await?;

    let run = fixture.begin().await?;
    assert!(run.seal(&mut feeds, &mut Vec::new()).await?.is_none());
    assert_eq!(fixture.number_of("baukit_activity_feed_keys").await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_block_of_an_erased_account_does_not_open_with_a_new_key() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.record(OWNER, 1, OLD_DAYS).await?;
    fixture.archive().await?.archive_feeds().await?;
    let old = fixture.tables.feed_of(OWNER).await?.ok_or("no feed")?;
    let stored = fixture
        .tables
        .blocks_of(old)
        .await?
        .pop()
        .ok_or("no block")?;
    let bytes = fixture
        .stores
        .read_block(stored.segment, stored.block.range.clone(), &stored.stores)
        .await?;

    fixture.log.forget(OWNER).await?;
    fixture.record(OWNER, 2, OLD_DAYS).await?;
    let new = fixture.tables.feed_of(OWNER).await?.ok_or("no feed")?;
    let keys = fixture.keys.load_or_create(&[old, new]).await?.keys;

    assert_eq!(keys.keys().copied().collect::<Vec<_>>(), [new]);
    let key = keys.get(&new).ok_or("no key")?;
    assert!(open_activity_block(stored.segment, old, key, &bytes).is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_second_run_keeps_the_key_of_the_feed() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    let archive = fixture.archive().await?;
    fixture.record(OWNER, 1, OLD_DAYS).await?;
    assert_eq!(archive.archive_feeds().await?.entries, 1);
    let feed = fixture.tables.feed_of(OWNER).await?.ok_or("no feed")?;
    let first = fixture.keys.load(&[feed]).await?.keys;

    fixture.record(OWNER, 2, OLD_DAYS).await?;
    assert_eq!(archive.archive_feeds().await?.entries, 1);

    let second = fixture.keys.load(&[feed]).await?.keys;
    assert_eq!(first[&feed].as_bytes(), second[&feed].as_bytes());
    assert_eq!(fixture.feed(OWNER).await?.len(), 2);
    Ok(())
}

/// The row of `feed` that `entry` came from, by the names of its columns.
fn as_row(feed: Uuid, entry: &ArchivedActivity) -> serde_json::Value {
    let ArchivedActivity {
        id,
        occurred_at,
        action,
        outcome,
        actor,
        via,
        target_kind,
        target_id,
        count,
        decision,
    } = entry;
    let (actor_kind, actor_feed) = match actor {
        ArchivedActor::Owner => ("self", None),
        ArchivedActor::Member(member) => ("member", Some(member)),
        ArchivedActor::Support => ("support", None),
        ArchivedActor::System => ("system", None),
    };
    let (via, via_id) = match via {
        Via::Session => ("session", None),
        Via::ApiToken(token) => ("api_token", Some(token)),
        Via::OauthClient(grant) => ("oauth_client", Some(grant)),
        Via::System => ("system", None),
    };
    let (decision, pending_action_id) = match decision {
        None => (None, None),
        Some(ActivityDecision::Approved(action)) => (Some("approved"), Some(action)),
        Some(ActivityDecision::Rejected(action)) => (Some("rejected"), Some(action)),
    };
    serde_json::json!({
        "feed": feed,
        "id": id,
        "occurred_at": occurred_at.as_millisecond(),
        "action": action,
        "outcome": outcome,
        "actor_kind": actor_kind,
        "actor_feed": actor_feed,
        "via": via,
        "via_id": via_id,
        "target_kind": target_kind,
        "target_id": target_id,
        "item_count": count,
        "decision": decision,
        "pending_action_id": pending_action_id,
    })
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_archived_entry_holds_every_column_of_its_row() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.record(OWNER, 1, OLD_DAYS).await?;
    let organization = FeedOwner::Organization(Uuid::from_u128(9));
    let approved = Some(ActivityDecision::Approved(Uuid::from_u128(5)));
    let rejected = Some(ActivityDecision::Rejected(Uuid::from_u128(6)));
    for (outcome, decision, days_ago) in [
        (Outcome::Succeeded, approved, OLD_DAYS + 1),
        (Outcome::Denied, rejected, OLD_DAYS),
    ] {
        let activity = NewActivity {
            owner: organization,
            actor: ActivityActor::Member(OWNER.id()),
            via: Via::OauthClient(Uuid::from_u128(7)),
            action: Edited,
            target: Some(Uuid::from_u128(3)),
            count: std::num::NonZeroU32::new(4).ok_or("no count")?,
            outcome,
            decision,
        };
        fixture
            .log
            .record(activity, fixture.base.days_ago(days_ago))
            .await?;
    }
    let feed = fixture
        .tables
        .feed_of(organization)
        .await?
        .ok_or("no feed")?;
    let rows: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT to_jsonb(entry) || jsonb_build_object('occurred_at', \
           (extract(epoch FROM occurred_at) * 1000)::bigint) \
         FROM baukit_activity_entries AS entry WHERE feed = $1 ORDER BY id DESC",
    )
    .bind(feed)
    .fetch_all(&fixture.base.pool)
    .await?;
    let empty: Vec<_> = rows[0]
        .as_object()
        .ok_or("no row")?
        .iter()
        .filter(|(_, value)| value.is_null())
        .collect();
    assert!(empty.is_empty(), "the test must fill {empty:?}");

    fixture.archive().await?.archive_feeds().await?;
    assert_eq!(fixture.hot().await?, 0);
    let mut blocks = fixture.tables.blocks_of(feed).await?;
    let stored = blocks.pop().ok_or("no block")?;
    let bytes = fixture
        .stores
        .read_block(stored.segment, stored.block.range.clone(), &stored.stores)
        .await?;
    let keys = fixture.keys.load(&[feed]).await?.keys;
    let key = keys.get(&feed).ok_or("no key")?;
    let mut archived = open_activity_block(stored.segment, feed, key, &bytes)?;
    archived.sort_by_key(|entry| std::cmp::Reverse(entry.id));
    let archived: Vec<_> = archived.iter().map(|entry| as_row(feed, entry)).collect();
    assert_eq!(archived, rows);

    let read = fixture.feed(organization).await?;
    let decisions: Vec<_> = read.iter().map(|entry| entry.decision).collect();
    assert_eq!(decisions, [rejected, approved]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_rotation_of_the_ring_keeps_every_block_readable() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.record(OWNER, 1, OLD_DAYS).await?;
    fixture.archive().await?.archive_feeds().await?;

    fixture.rotate().await?;

    let versions: Vec<i32> =
        sqlx::query_scalar("SELECT DISTINCT key_version FROM baukit_activity_feed_keys")
            .fetch_all(&fixture.base.pool)
            .await?;
    assert_eq!(versions, [2]);
    assert_eq!(targets(&fixture.feed(OWNER).await?), [1]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_reader_that_saw_the_rows_before_the_move_gets_each_entry_once() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.record(OWNER, 1, OLD_DAYS).await?;
    fixture.record(OWNER, 2, 1).await?;
    let feed = fixture.tables.feed_of(OWNER).await?.ok_or("no feed")?;
    let archive = fixture.archive().await?;

    let moved = async || {
        assert_eq!(archive.archive_feeds().await?.entries, 1);
        Ok(())
    };
    let read = archive.stretch(feed, everything(10), moved).await?;

    assert_eq!(targets_in(&read), [2, 1]);
    assert_eq!(fixture.hot().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_row_that_cannot_be_read_holds_back_only_its_feed() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.record(OWNER, 1, OLD_DAYS + 9).await?;
    fixture.record(OWNER, 2, OLD_DAYS).await?;
    fixture.record(OTHER, 3, OLD_DAYS + 9).await?;
    fixture.record(OTHER, 4, OLD_DAYS).await?;
    let feed = fixture.tables.feed_of(OWNER).await?.ok_or("no feed")?;
    sqlx::raw_sql(
        "ALTER TABLE baukit_activity_entries DROP CONSTRAINT IF EXISTS baukit_activity_entries_via_check",
    )
    .execute(&fixture.base.pool)
    .await?;
    let changed = sqlx::query(
        "UPDATE baukit_activity_entries SET via = 'later' WHERE feed = $1 \
         AND occurred_at = (SELECT min(occurred_at) FROM baukit_activity_entries WHERE feed = $1)",
    )
    .bind(feed)
    .execute(&fixture.base.pool)
    .await?;
    assert_eq!(changed.rows_affected(), 1);
    let archive = fixture.archive().await?;

    let done = archive.archive_feeds().await?;

    assert_eq!((done.segments, done.entries, done.held_back), (2, 2, 1));
    assert!(!done.unfinished);
    assert_eq!(fixture.hot().await?, 2);
    assert_eq!(targets(&fixture.feed(OTHER).await?), [4, 3]);
    assert!(archive.oldest_due_age().await?.is_some());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_key_that_does_not_open_holds_back_only_its_feed() -> TestResult {
    for damage in [
        "ciphertext = set_byte(ciphertext, 0, get_byte(ciphertext, 0) # 1)",
        "ring = 'other'",
    ] {
        let fixture = ActivityFixture::new().await?;
        fixture.record(OWNER, 1, OLD_DAYS + 9).await?;
        assert_eq!(fixture.archive().await?.archive_feeds().await?.entries, 1);
        let feed = fixture.tables.feed_of(OWNER).await?.ok_or("no feed")?;
        sqlx::raw_sql(
            "INSERT INTO baukit_key_rings (ring, root_key_since) VALUES ('other', now()); \
             INSERT INTO baukit_data_keys (ring, version, state, wrapped_key, state_changed_at) \
             SELECT 'other', version, state, wrapped_key, state_changed_at FROM baukit_data_keys",
        )
        .execute(&fixture.base.pool)
        .await?;
        let sql = format!("UPDATE baukit_activity_feed_keys SET {damage} WHERE feed = $1");
        let changed = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(feed)
            .execute(&fixture.base.pool)
            .await?;
        assert_eq!(changed.rows_affected(), 1, "{damage}");
        fixture.record(OWNER, 2, OLD_DAYS).await?;
        fixture.record(OTHER, 3, OLD_DAYS).await?;
        let archive = fixture.archive().await?;

        let done = archive.archive_feeds().await?;

        assert_eq!((done.entries, done.held_back), (1, 1), "{damage}");
        assert!(!done.unfinished, "{damage}");
        assert_eq!(targets(&fixture.feed(OTHER).await?), [3], "{damage}");
        assert_eq!(fixture.hot().await?, 1, "{damage}");
        assert!(fixture.feed(OWNER).await.is_err(), "{damage}");
        assert!(archive.oldest_due_age().await?.is_some(), "{damage}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_archived_entry_names_a_member_only_until_the_member_is_erased() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    let organization = FeedOwner::Organization(uuid::Uuid::from_u128(9));
    let member = ActivityActor::Member(OWNER.id());
    fixture.act(organization, member, 1, OLD_DAYS).await?;
    fixture.archive().await?.archive_feeds().await?;

    let feed = fixture.feed(organization).await?;
    assert_eq!(feed[0].actor, RecordedActor::Member(OWNER.id()));

    fixture.log.forget(OWNER).await?;
    let feed = fixture.feed(organization).await?;
    assert_eq!(feed[0].actor, RecordedActor::FormerMember);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn expired_and_young_entries_are_not_archived() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    for (target, days) in [(1, 401), (2, 91), (3, 100), (4, 300)] {
        fixture.record(OWNER, target, days).await?;
    }

    let done = fixture.archive().await?.archive_feeds().await?;

    assert_eq!((done.segments, done.entries), (2, 2));
    assert_eq!(fixture.hot().await?, 2);
    assert_eq!(targets(&fixture.feed(OWNER).await?), [2, 3, 4]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_full_batch_goes_on_with_the_rest_of_its_days() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    for target in 1..=5 {
        fixture.record(OWNER, target, OLD_DAYS).await?;
    }
    let start = fixture.base.days_ago(OLD_DAYS).to_sqlx();
    for expected in [
        FeedsOutcome::Stored(2),
        FeedsOutcome::Stored(2),
        FeedsOutcome::Stored(1),
        FeedsOutcome::Nothing,
    ] {
        let run = fixture.begin().await?;
        assert_eq!(run.finish(start, 2, &mut Vec::new()).await?, expected);
    }
    assert_eq!(fixture.feed(OWNER).await?.len(), 5);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn two_stores_that_are_one_keep_every_entry() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.record(OWNER, 1, OLD_DAYS).await?;
    let same = two(&fixture.store, &fixture.store);

    let failed = fixture.archive_with(same).await?.archive_feeds().await;

    assert!(
        matches!(failed, Err(AuditArchiveError::SameStore)),
        "{failed:?}"
    );
    assert_eq!(fixture.hot().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_lost_first_store_leaves_the_second_copy_readable() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.record(OWNER, 1, OLD_DAYS).await?;
    let (first, second) = (MemoryArchiveStore::new(), MemoryArchiveStore::new());
    let archive = fixture.archive_with(two(&first, &second)).await?;
    archive.archive_feeds().await?;

    first.set_reachable(false);

    assert_eq!(targets(&whole_feed(&archive, OWNER).await?), [1]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_feed_works_without_the_tables_of_its_archive_and_only_the_archive_names_them()
-> TestResult {
    let base = Fixture::new().await?;
    let log = crate::PostgresActivityLog::new(base.pool.clone());
    let activity = NewActivity {
        owner: OWNER,
        actor: ActivityActor::Owner,
        via: crate::Via::Session,
        action: crate::archive_job::activity_fixture::Edited,
        target: None,
        count: std::num::NonZeroU32::MIN,
        outcome: crate::Outcome::Succeeded,
        decision: None,
    };
    log.record(activity, base.days_ago(401)).await?;
    assert_eq!(
        log.delete_expired(base.now, std::num::NonZeroU32::MIN)
            .await?,
        1
    );
    assert!(log.forget(OWNER).await?);
    base.mixed_chain("tenant-a").await?;
    let chains = base.archive(one(&MemoryArchiveStore::new())).await?;
    assert_eq!(chains.archive_chains().await?.segments, 1);

    let stores = one(&MemoryArchiveStore::new());
    let opened = ActivityArchive::open(base.pool.clone(), stores, ring_of(&base)?).await;

    let error = opened.err().ok_or("opened without its tables")?;
    assert!(
        error
            .to_string()
            .contains("0005_baukit_activity_archive.sql"),
        "{error}"
    );
    Ok(())
}
