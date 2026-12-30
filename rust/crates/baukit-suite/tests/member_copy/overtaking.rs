//! Pages, events, removals and erasures that overtake each other.

use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};

use super::world::{ACME, LEASE, TestResult, UMBRELLA, World};

const NOBODY: [&str; 0] = [];

/// The fake answers one person a page, so `alice` is on the first page and `bob` on the second.
async fn world_with_both() -> TestResult<Arc<World>> {
    let world = Arc::new(World::new().await?);
    world.allow(ACME, &["alice", "bob"]).await;
    Ok(world)
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_old_page_does_not_bring_a_removed_person_back() -> TestResult {
    let world = world_with_both().await?;
    world.ask_for_listing(ACME).await?;
    world.run_jobs().await?;

    world.ask_for_listing(ACME).await?;
    let mut second_page = world.hub.hold_page(1).await;
    let listing = world.start_job();
    second_page.reached().await;
    world.hub.remove(ACME, "alice").await;
    world.copy.read_person("alice").await?;
    assert_eq!(world.members(ACME).await?, ["bob"]);

    second_page.release();
    listing.await??;
    assert_eq!(world.members(ACME).await?, ["bob"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_old_page_does_not_bring_back_a_person_who_never_had_a_row() -> TestResult {
    let world = world_with_both().await?;
    world.ask_for_listing(ACME).await?;
    let mut second_page = world.hub.hold_page(1).await;
    let listing = world.start_job();
    second_page.reached().await;
    world.hub.remove(ACME, "alice").await;
    world.copy.read_person("alice").await?;

    second_page.release();
    listing.await??;
    assert_eq!(world.members(ACME).await?, ["bob"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_older_of_two_listings_changes_nothing() -> TestResult {
    let world = world_with_both().await?;
    world.ask_for_listing(ACME).await?;
    let mut second_page = world.hub.hold_page(1).await;
    let older = world.start_job();
    second_page.reached().await;
    world.hub.remove(ACME, "alice").await;
    let after_the_lease = Timestamp::now() + SignedDuration::try_from(LEASE * 2)?;
    let newer = world.run_job_at(after_the_lease).await?;
    newer.ok_or("no job was due")??;
    assert_eq!(world.members(ACME).await?, ["bob"]);

    second_page.release();
    assert!(older.await?.is_err(), "the older job lost its lease");
    assert_eq!(world.members(ACME).await?, ["bob"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_event_during_a_read_gets_a_read_of_its_own() -> TestResult {
    let world = world_with_both().await?;
    world.ask_for_listing(ACME).await?;
    world.run_jobs().await?;

    world.seat_event(ACME, "alice").await?;
    let mut page = world.hub.hold_page(0).await;
    let read = world.start_job();
    page.reached().await;
    world.hub.remove(ACME, "alice").await;
    world.seat_event(ACME, "alice").await?;
    page.release();
    read.await??;

    let mut connection = world.pool.acquire().await?;
    let access = world.copy.access(&mut connection, ACME, "alice").await?;
    assert!(access.role.is_some() && access.read_pending);
    world.run_jobs().await?;
    let access = world.copy.access(&mut connection, ACME, "alice").await?;
    assert!(access.role.is_none() && !access.read_pending);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_person_whom_the_answer_for_everybody_skips_is_read_again() -> TestResult {
    let world = world_with_both().await?;
    world.ask_for_listing(ACME).await?;
    world.run_jobs().await?;

    let mut old_answer = world.hub.hold_page(0).await;
    let copy = Arc::clone(&world.copy);
    let read = tokio::spawn(async move { copy.read_person("alice").await });
    old_answer.reached().await;

    world.hub.remove(ACME, "alice").await;
    world.organization_event(ACME).await?;
    let mut page = world.hub.hold_page(0).await;
    let listing = world.start_job();
    page.reached().await;
    old_answer.release();
    read.await??;
    page.release();
    listing.await??;
    assert_eq!(world.members(ACME).await?, ["alice", "bob"]);

    world.run_jobs().await?;
    assert_eq!(world.members(ACME).await?, ["bob"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_listing_after_an_erasure_does_not_bring_the_person_back() -> TestResult {
    let world = world_with_both().await?;
    world.create_account("alice").await?;
    world.ask_for_listing(ACME).await?;
    world.run_jobs().await?;

    world.erase("alice").await?;
    world.ask_for_listing(ACME).await?;
    world.run_jobs().await?;
    assert_eq!(world.members(ACME).await?, ["bob"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_running_listing_does_not_bring_an_erased_person_back() -> TestResult {
    let world = world_with_both().await?;
    world.ask_for_listing(ACME).await?;
    let mut second_page = world.hub.hold_page(1).await;
    let listing = world.start_job();
    second_page.reached().await;
    world.erase("alice").await?;
    second_page.release();
    listing.await??;
    assert_eq!(world.members(ACME).await?, ["bob"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_deletes_what_the_copy_knows_about_a_person() -> TestResult {
    let world = world_with_both().await?;
    world.ask_for_listing(ACME).await?;
    world.run_jobs().await?;
    world.copy.read_person("alice").await?;
    world.seat_event(ACME, "alice").await?;
    world.erase("alice").await?;
    world.seat_event(ACME, "alice").await?;
    assert_eq!(world.open_requests().await?, 0);
    for table in [
        "platform_members",
        "platform_member_people",
        "platform_member_requests",
    ] {
        let rows: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {table} WHERE suite_subject = 'alice'"
        )))
        .fetch_one(&world.pool)
        .await?;
        assert_eq!(rows, 0, "{table}");
    }
    Ok(())
}

/// The numbers come from a sequence, so the higher one can commit first.
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_read_that_starts_during_an_open_write_wins_after_its_commit() -> TestResult {
    let world = Arc::new(World::new().await?);
    world.allow(ACME, &["alice"]).await;

    let mut product = world.pool.begin().await?;
    sqlx::query("LOCK TABLE product_members IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *product)
        .await?;
    let copy = Arc::clone(&world.copy);
    let open_write = tokio::spawn(async move { copy.read_person("alice").await });
    world.someone_waits_for_a_lock().await?;

    world.hub.remove(ACME, "alice").await;
    let mut page = world.hub.hold_page(0).await;
    let copy = Arc::clone(&world.copy);
    let later_read = tokio::spawn(async move { copy.read_person("alice").await });
    page.reached().await;
    product.commit().await?;
    open_write.await??;
    assert_eq!(world.members(ACME).await?, ["alice"]);

    page.release();
    later_read.await??;
    assert_eq!(world.members(ACME).await?, NOBODY);
    Ok(())
}

/// A write takes its number before it commits. A read that started in between is older than the
/// answer that the write stores, so it must not count.
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_read_that_started_before_an_open_write_loses_after_its_commit() -> TestResult {
    let world = Arc::new(World::new().await?);
    world.allow(ACME, &["alice"]).await;
    let mut old_page = world.hub.hold_page(0).await;
    let copy = Arc::clone(&world.copy);
    let old_read = tokio::spawn(async move { copy.read_person("alice").await });
    old_page.reached().await;

    world.hub.remove(ACME, "alice").await;
    let mut product = world.pool.begin().await?;
    world
        .erasures
        .lock_subjects(&mut product, &["alice"])
        .await?;
    let copy = Arc::clone(&world.copy);
    let open_write = tokio::spawn(async move { copy.read_person("alice").await });
    world.someone_waits_for_a_lock().await?;
    let calls = world.hub.calls();
    old_page.release();
    product.commit().await?;
    open_write.await??;
    old_read.await??;
    assert_eq!(world.members(ACME).await?, NOBODY);
    assert!(world.hub.calls() > calls, "the old answer was read again");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_read_of_a_person_answers_for_all_organizations() -> TestResult {
    let world = world_with_both().await?;
    world.allow(UMBRELLA, &["alice"]).await;
    for organization in [ACME, UMBRELLA] {
        world.ask_for_listing(organization).await?;
    }
    world.run_jobs().await?;

    world.hub.remove(ACME, "alice").await;
    world.hub.remove(UMBRELLA, "alice").await;
    world.seat_event(ACME, "alice").await?;
    world.seat_event(UMBRELLA, "alice").await?;
    let before = world.hub.calls();
    world.run_jobs().await?;
    assert_eq!(world.hub.calls() - before, 1);
    assert_eq!(world.members(ACME).await?, ["bob"]);
    assert_eq!(world.members(UMBRELLA).await?, NOBODY);
    assert_eq!(world.open_requests().await?, 0);
    Ok(())
}
