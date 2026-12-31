//! An organization with more members than the copy lists.

use std::sync::Arc;

use baukit_suite::platform::member_copy::{MemberCopySettings, member_sweep};
use baukit_telemetry::testing::TraceCapture;
use jiff::{SignedDuration, Timestamp};

use metrics_util::debugging::DebuggingRecorder;

use super::{
    jobs::metric,
    world::{ACME, TestResult, UMBRELLA, World, settings},
};

/// One page per member, and the listing stops at the first one too many.
const LISTING_CALLS: usize = 3;

async fn small_limit() -> TestResult<Arc<World>> {
    let world = World::with(MemberCopySettings {
        max_members: 2,
        ..settings()
    });
    let world = Arc::new(world.await?);
    world.allow(ACME, &["alice", "bob", "carol", "dave"]).await;
    world.allow(UMBRELLA, &["erin"]).await;
    Ok(world)
}

async fn make_older(world: &World, table: &str, column: &str) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {table} SET {column} = {column} - interval '61 minutes'"
    )))
    .execute(&world.pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn events_of_a_too_large_organization_cost_one_call_each() -> TestResult {
    let world = small_limit().await?;
    let logs = TraceCapture::install();
    world.seat_event(ACME, "alice").await?;
    world.run_jobs().await?;
    assert_eq!(world.hub.calls(), LISTING_CALLS + 1);
    assert_eq!(world.members(ACME).await?, ["alice"]);

    let before = world.hub.calls();
    world.hub.remove(ACME, "alice").await;
    for person in ["alice", "bob", "carol"] {
        world.seat_event(ACME, person).await?;
        world.organization_event(ACME).await?;
        world.run_jobs().await?;
    }
    assert_eq!(world.hub.calls(), before + 3);
    assert_eq!(world.members(ACME).await?, ["bob", "carol"]);

    world.organization_event(UMBRELLA).await?;
    world.run_jobs().await?;
    assert_eq!(world.members(UMBRELLA).await?, ["erin"]);
    assert_eq!(world.hub.calls(), before + 4);
    let lines = logs.log_lines();
    let errors = lines.iter().filter(|line| line["level"] == "ERROR");
    assert_eq!(errors.count(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_sweep_lists_a_too_large_organization_again_after_an_hour() -> TestResult {
    let world = small_limit().await?;
    world.organization_event(ACME).await?;
    world.run_jobs().await?;
    make_older(&world, "platform_member_requests", "asked_time").await?;

    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    member_sweep()?
        .enqueue_initial(&world.store, Timestamp::now())
        .await?;
    world.organization_event(ACME).await?;
    world.run_jobs().await?;
    assert_eq!(world.hub.calls(), LISTING_CALLS);
    let age = metric(&snapshotter, "platform_member_requests_oldest_age_seconds");
    assert!(age.is_some_and(|age| age > 3600.0));

    make_older(&world, "platform_member_organizations", "too_large_time").await?;
    world.hub.remove(ACME, "carol").await;
    world.hub.remove(ACME, "dave").await;
    let next_sweep = Timestamp::now() + SignedDuration::from_mins(5);
    world.run_job_at(next_sweep).await?.ok_or("no sweep")??;
    world.run_jobs().await?;
    assert_eq!(world.members(ACME).await?, ["alice", "bob"]);
    assert_eq!(world.open_requests().await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn people_of_events_go_before_the_next_try_of_a_listing() -> TestResult {
    let world = small_limit().await?;
    world.seat_event(ACME, "alice").await?;
    world.run_jobs().await?;
    make_older(&world, "platform_member_organizations", "too_large_time").await?;
    world.hub.remove(ACME, "alice").await;
    world.seat_event(ACME, "alice").await?;

    let mut page = world.hub.hold_page(1).await;
    let job = world.start_job();
    page.reached().await;
    let nobody: [&str; 0] = [];
    assert_eq!(world.members(ACME).await?, nobody);
    page.release();
    job.await??;
    assert_eq!(world.open_requests().await?, 1);
    Ok(())
}
