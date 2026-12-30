//! The jobs that read the hub after an event.

use std::{sync::Arc, time::Duration};

use baukit_jobs::{JobStore as _, JobWakeup, WorkerConfig, WorkerRunner, spawn_enqueue_listener};
use baukit_runtime::ShutdownToken;
use baukit_suite::platform::{
    HubError,
    member_copy::{MemberCopySettings, MemberJobs, member_sweep},
};
use jiff::{SignedDuration, Timestamp};
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use super::world::{ACME, LEASE, TestResult, UMBRELLA, World, settings};

const NOBODY: [&str; 0] = [];
/// Longer than any test waits, so only a wake-up brings a job in time.
const NO_POLL: Duration = Duration::from_mins(10);
const PATIENCE: Duration = Duration::from_secs(20);

fn later() -> TestResult<Timestamp> {
    Ok(Timestamp::now() + SignedDuration::try_from(LEASE * 2)?)
}

fn forbidden() -> HubError {
    HubError::Rejected {
        status: 403,
        code: Some("product_disabled".to_owned()),
    }
}

pub fn metric(snapshotter: &Snapshotter, name: &str) -> Option<f64> {
    let metrics = snapshotter.snapshot().into_vec();
    metrics.into_iter().find_map(|(key, _, _, value)| {
        let value = match value {
            DebugValue::Gauge(value) => value.into_inner(),
            DebugValue::Counter(_) | DebugValue::Histogram(_) => return None,
        };
        (key.key().name() == name).then_some(value)
    })
}

/// Sends events of new organizations, because only a new job wakes the worker and an organization
/// has one at a time.
async fn until_the_worker_hears_events(world: &World) -> TestResult {
    loop {
        world.organization_event(Uuid::new_v4()).await?;
        sleep(Duration::from_millis(50)).await;
        if world.open_requests().await? == 0 {
            return Ok(());
        }
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_worker_reads_the_hub_as_soon_as_the_event_is_stored() -> TestResult {
    let world = Arc::new(World::new().await?);
    let shutdown = ShutdownToken::new(Duration::from_secs(10));
    let wakeup = JobWakeup::new();
    let listener = spawn_enqueue_listener(world.pool.clone(), wakeup.clone(), shutdown.clone());
    let config = WorkerConfig {
        poll_interval: NO_POLL,
        idle_poll_max: NO_POLL,
        ..WorkerConfig::default()
    };
    let jobs = MemberJobs::new(Arc::clone(&world.copy));
    let runner = WorkerRunner::new(Arc::new(world.store.clone()), Arc::new(jobs), config)?
        .with_wakeup(wakeup);
    let runner = tokio::spawn(runner.run(shutdown.clone()));

    world.allow(ACME, &["alice"]).await;
    timeout(PATIENCE, async {
        until_the_worker_hears_events(&world).await?;
        world.seat_event(ACME, "alice").await?;
        while world.members(ACME).await?.is_empty() {
            sleep(Duration::from_millis(10)).await;
        }
        world.hub.remove(ACME, "alice").await;
        world.seat_event(ACME, "alice").await?;
        while !world.members(ACME).await?.is_empty() {
            sleep(Duration::from_millis(10)).await;
        }
        TestResult::Ok(())
    })
    .await??;
    shutdown.trigger();
    runner.await??;
    listener.await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn two_workers_do_not_read_the_same_organization() -> TestResult {
    let world = Arc::new(World::new().await?);
    world.allow(ACME, &["alice"]).await;
    world.allow(UMBRELLA, &["bob"]).await;
    world.seat_event(ACME, "alice").await?;
    let mut page = world.hub.hold_page(0).await;
    let first = world.start_job();
    page.reached().await;

    world.seat_event(ACME, "alice").await?;
    assert!(world.run_job().await?.is_none());
    world.seat_event(UMBRELLA, "bob").await?;
    world.run_job().await?.ok_or("no job for the other one")??;
    assert_eq!(world.members(UMBRELLA).await?, ["bob"]);

    page.release();
    first.await??;
    assert_eq!(world.members(ACME).await?, ["alice"]);
    assert_eq!(world.open_requests().await?, 2);
    world.run_jobs().await?;
    assert_eq!(world.open_requests().await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_worker_that_dies_leaves_its_requests_to_another_one() -> TestResult {
    let world = Arc::new(World::new().await?);
    world.allow(ACME, &["alice"]).await;
    world.seat_event(ACME, "alice").await?;
    let mut page = world.hub.hold_page(0).await;
    let job = world.start_job();
    page.reached().await;
    job.abort();
    assert!(job.await.is_err());
    assert_eq!(world.open_requests().await?, 2);

    world.run_job_at(later()?).await?.ok_or("no job is due")??;
    assert_eq!(world.members(ACME).await?, ["alice"]);
    assert_eq!(world.open_requests().await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_organization_that_the_hub_refuses_does_not_stop_the_others() -> TestResult {
    let world = World::new().await?;
    world.allow(ACME, &["alice"]).await;
    world.allow(UMBRELLA, &["bob"]).await;
    world.hub.refuse(ACME, Some(forbidden())).await;
    world.organization_event(ACME).await?;
    world.organization_event(UMBRELLA).await?;
    let refused = world.run_job().await?.ok_or("no job was due")?;
    assert!(refused.is_err_and(|error| error.is_retryable()));
    world.run_jobs().await?;
    assert_eq!(world.members(UMBRELLA).await?, ["bob"]);
    assert_eq!(world.members(ACME).await?, NOBODY);

    world.hub.refuse(ACME, None).await;
    world.run_job_at(later()?).await?.ok_or("no second try")??;
    assert_eq!(world.members(ACME).await?, ["alice"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_read_without_a_free_call_waits_and_keeps_its_attempts() -> TestResult {
    let world = World::with(MemberCopySettings {
        calls_per_minute: 1,
        ..settings()
    })
    .await?;
    for organization in [ACME, UMBRELLA] {
        world.allow(organization, &["alice"]).await;
        world.organization_event(organization).await?;
    }
    world.run_job().await?.ok_or("no job was due")??;
    let waiting = world.run_job().await?.ok_or("no job was due")?;
    let delay = waiting.err().and_then(|error| error.deferral());
    assert!(delay.is_some_and(|delay| delay > Duration::from_secs(30)));
    assert_eq!(world.hub.calls(), 1);
    assert_eq!(world.open_requests().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_sweep_lists_again_and_repairs_a_lost_event() -> TestResult {
    let world = World::new().await?;
    world.allow(ACME, &["alice", "bob"]).await;
    world.organization_event(ACME).await?;
    world.run_jobs().await?;
    world.hub.remove(ACME, "alice").await;

    member_sweep()?
        .enqueue_initial(&world.store, Timestamp::now())
        .await?;
    world.run_jobs().await?;
    assert_eq!(world.members(ACME).await?, ["alice", "bob"]);

    sqlx::query(
        "UPDATE platform_member_organizations SET listed_time = now() - interval '25 hours'",
    )
    .execute(&world.pool)
    .await?;
    let next_sweep = Timestamp::now() + SignedDuration::from_mins(5);
    world.run_job_at(next_sweep).await?.ok_or("no sweep")??;
    world.run_jobs().await?;
    assert_eq!(world.members(ACME).await?, ["bob"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_sweep_restarts_a_read_that_gave_up_and_reports_its_age() -> TestResult {
    let world = World::new().await?;
    world.allow(ACME, &["alice"]).await;
    world.organization_event(ACME).await?;
    sqlx::query("UPDATE job_outbox SET status = 'failed', failure_reason = 'permanent'")
        .execute(&world.pool)
        .await?;
    for (table, column) in [
        ("platform_member_requests", "asked_time"),
        ("platform_member_people", "read_time"),
    ] {
        if table == "platform_member_people" {
            world.copy.read_person("bob").await?;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {table} SET {column} = now() - interval '2 days'"
        )))
        .execute(&world.pool)
        .await?;
    }

    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let sweep = member_sweep()?;
    sweep
        .enqueue_initial(&world.store, Timestamp::now())
        .await?;
    world.run_job().await?.ok_or("no sweep")??;
    let age = metric(&snapshotter, "platform_member_requests_oldest_age_seconds");
    assert!(age.is_some_and(|age| (172_800.0..180_000.0).contains(&age)));
    let people: i64 = sqlx::query_scalar("SELECT count(*) FROM platform_member_people")
        .fetch_one(&world.pool)
        .await?;
    assert_eq!(people, 0);

    world.run_jobs().await?;
    assert_eq!(world.members(ACME).await?, ["alice"]);
    let queued = world.store.queue_depth(&[sweep.job_type()]).await?;
    assert_eq!(queued.pending, 1);
    Ok(())
}
