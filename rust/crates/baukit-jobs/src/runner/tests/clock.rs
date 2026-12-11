use baukit_test::SimClock;

use super::*;
use crate::runner::attempt::lease_deadline;

const LEASE: Duration = Duration::from_secs(60);

#[tokio::test(start_paused = true)]
async fn the_lease_deadline_follows_the_runner_clock() {
    let clock = SimClock::from_seed(9);
    let mut job = fake_job(1);
    job.locked_until = Some(clock.now() + SignedDuration::from_secs(30));

    let fresh = lease_deadline(&clock, &job, LEASE);
    assert_eq!(fresh.into_std() - clock.instant(), Duration::from_secs(30));

    tokio::time::advance(Duration::from_secs(20)).await;
    let later = lease_deadline(&clock, &job, LEASE);
    assert_eq!(later.into_std() - clock.instant(), Duration::from_secs(10));

    tokio::time::advance(Duration::from_secs(20)).await;
    assert_eq!(
        lease_deadline(&clock, &job, LEASE).into_std(),
        clock.instant()
    );
}
