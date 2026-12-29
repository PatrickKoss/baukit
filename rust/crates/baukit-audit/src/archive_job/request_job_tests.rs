//! Docker-gated tests of the requests for archived activity, from the question to the purge.

use std::{
    error::Error,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use baukit_core::maintenance::{PurgeError, Purges};
use baukit_jobs::{JobLease, JobStore as _, PostgresJobStore};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::ToSqlx as _;

use super::*;
use crate::{
    ACTIVITY_REQUEST_WINDOW, ACTIVITY_RESULT_LIFE, ACTIVITY_RETENTION, ActivityEntry,
    ActivityLog as _, ActivityPeriod, ActivityRequest, ActivityRequestError, ActivityRequester,
    ActivityRequests as _, MemoryArchiveStore, NoAuditEvents,
    activity::{REQUEST_DEADLINE, StoredState, admit, listed},
    archive_job::{
        PostgresActivityRequests,
        activity_fixture::{ActivityFixture, OTHER, OWNER, everything, targets_in},
        activity_request_purges,
        fixture::{OLD_DAYS, TestResult},
    },
};

const LEASE: Duration = Duration::from_secs(60);
const MICROSECOND: SignedDuration = SignedDuration::from_micros(1);
const DAY: SignedDuration = SignedDuration::from_hours(24);

#[derive(Clone, Default)]
struct Notices {
    sent: Arc<Mutex<Vec<(Uuid, Uuid)>>>,
    down: Arc<AtomicBool>,
}

impl Notices {
    fn sent(&self) -> Vec<(Uuid, Uuid)> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl ActivityRequestNotice for Notices {
    async fn ready(&self, account: Uuid, request: Uuid) -> Result<(), JobError> {
        if self.down.load(Ordering::Relaxed) {
            return Err(JobError::retryable("down"));
        }
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((account, request));
        Ok(())
    }
}

type Job = ActivityRequestJob<MemoryArchiveStore, Notices>;

struct Desk {
    fixture: ActivityFixture,
    api: PostgresActivityRequests<NoAuditEvents>,
    jobs: PostgresJobStore,
    job: Job,
    notices: Notices,
}

impl Desk {
    async fn new() -> Result<Self, Box<dyn Error>> {
        let fixture = ActivityFixture::new().await?;
        fixture.base.add_jobs().await?;
        let jobs = PostgresJobStore::new(fixture.base.pool.clone());
        let notices = Notices::default();
        Ok(Self {
            api: PostgresActivityRequests::new(
                fixture.base.pool.clone(),
                fixture.ring.clone(),
                NoAuditEvents,
                jobs.clone(),
            ),
            job: ActivityRequestJob::open(fixture.archive().await?, notices.clone()).await?,
            jobs,
            notices,
            fixture,
        })
    }

    async fn ask(&self) -> Result<ActivityRequest, ActivityRequestError> {
        let to = Timestamp::now() + SignedDuration::from_mins(1);
        let period = ActivityPeriod::new(to - ACTIVITY_RETENTION, to)?;
        self.api.ask(requester(OWNER.id()), period).await
    }

    /// Runs the job of `request` as another worker or attempt would.
    async fn work(&self, request: Uuid) -> Result<(), JobError> {
        self.job.run(request, &cancellation()).await
    }

    async fn claim(&self) -> Result<Option<ClaimedJob>, Box<dyn Error>> {
        let types = self.job.job_types();
        Ok(self
            .jobs
            .claim("worker", types, Timestamp::now(), LEASE)
            .await?)
    }

    async fn state(&self, request: Uuid) -> Result<Option<ActivityRequestState>, Box<dyn Error>> {
        let made = self.api.list(OWNER.id()).await?;
        let found = made.into_iter().find(|made| made.id == request);
        Ok(found.map(|made| made.state))
    }

    /// The targets of all pages of a result.
    async fn result(&self, request: Uuid) -> Result<Option<Vec<u128>>, Box<dyn Error>> {
        let mut entries: Vec<ActivityEntry> = Vec::new();
        let mut number = Some(0);
        while let Some(part) = number {
            let Some(page) = self.api.read(OWNER.id(), request, part).await? else {
                return Ok(None);
            };
            entries.extend(page.entries);
            number = page.next;
        }
        let target = |entry: ActivityEntry| Some(entry.target_id?.as_u128());
        Ok(Some(entries.into_iter().filter_map(target).collect()))
    }

    async fn made_ago(&self, request: Uuid, age: SignedDuration) -> TestResult {
        self.made_at(request, Timestamp::now() - age).await
    }

    async fn made_at(&self, request: Uuid, at: Timestamp) -> TestResult {
        sqlx::query("UPDATE baukit_activity_requests SET created_at = $2 WHERE id = $1")
            .bind(request)
            .bind(at.to_sqlx())
            .execute(&self.fixture.base.pool)
            .await?;
        Ok(())
    }

    async fn expire(&self, request: Uuid) -> TestResult {
        sqlx::query(
            "UPDATE baukit_activity_requests SET expires_at = clock_timestamp() WHERE id = $1",
        )
        .bind(request)
        .execute(&self.fixture.base.pool)
        .await?;
        Ok(())
    }

    async fn purge(&self, now: Timestamp) -> Result<(), PurgeError> {
        let purges: Purges = activity_request_purges(self.fixture.base.pool.clone());
        for purge in purges.as_slice() {
            while purge.batch(now).await?.more {}
        }
        Ok(())
    }

    async fn purge_now(&self) -> TestResult {
        self.purge(Timestamp::now())
            .await
            .map_err(|error| error.to_string().into())
    }

    async fn parts(&self) -> Result<i64, sqlx::Error> {
        self.fixture
            .number_of("baukit_activity_request_parts")
            .await
    }

    async fn requests(&self) -> Result<i64, sqlx::Error> {
        self.fixture.number_of("baukit_activity_requests").await
    }

    /// A place for the first part of an attempt that a test plays step by step.
    async fn attempt(&self, request: Uuid) -> Result<(PartPlace, Vec<u8>), Box<dyn Error>> {
        let feed = self.fixture.tables.feed_of(OWNER).await?.ok_or("no feed")?;
        let place = PartPlace {
            feed,
            request,
            result: Uuid::new_v4(),
            number: 0,
        };
        let key = self.job.archive.key_of(feed).await?.ok_or("no key")?;
        Ok((place, seal_part(place, &key, &[])?))
    }
}

const fn requester(account: Uuid) -> ActivityRequester<'static> {
    ActivityRequester {
        account,
        subject: "subject",
    }
}

fn cancellation() -> JobCancellation {
    JobCancellation::detached(JobLease::new(Uuid::nil(), "worker", 1))
}

const fn is_ready(state: Option<ActivityRequestState>) -> bool {
    matches!(state, Some(ActivityRequestState::Ready { .. }))
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_account_asks_and_reads_the_entries_of_both_places() -> TestResult {
    let desk = Desk::new().await?;
    desk.fixture.record(OWNER, 1, OLD_DAYS).await?;
    desk.fixture.record(OWNER, 2, 1).await?;
    desk.fixture.record(OTHER, 3, OLD_DAYS).await?;
    desk.fixture.archive().await?.archive_feeds().await?;

    let asked = desk.ask().await?;
    assert_eq!(asked.state, ActivityRequestState::Queued);
    assert_eq!(desk.result(asked.id).await?, None);
    let claimed = desk.claim().await?.ok_or("no job")?;
    desk.job.handle(&claimed, cancellation()).await?;

    assert!(is_ready(desk.state(asked.id).await?));
    assert_eq!(desk.result(asked.id).await?, Some(vec![2, 1]));
    assert_eq!(desk.notices.sent(), [(OWNER.id(), asked.id)]);

    assert_eq!(desk.api.list(OTHER.id()).await?, []);
    assert_eq!(desk.api.read(OTHER.id(), asked.id, 0).await?, None);
    assert_eq!(desk.api.read(OWNER.id(), asked.id, 1).await?, None);
    assert_eq!(desk.api.read(OWNER.id(), Uuid::nil(), 0).await?, None);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_long_result_has_pages_and_an_empty_one_has_one() -> TestResult {
    let desk = Desk::new().await?;
    let many = u128::try_from(PART_ENTRIES)? + 1;
    for target in 1..=many {
        desk.fixture.record(OWNER, target, 1).await?;
    }
    let long = desk.ask().await?;
    desk.work(long.id).await?;
    let first = desk.api.read(OWNER.id(), long.id, 0).await?.ok_or("gone")?;
    assert_eq!((first.entries.len(), first.next), (PART_ENTRIES, Some(1)));
    let mut read = desk.result(long.id).await?.ok_or("gone")?;
    read.sort_unstable();
    assert_eq!(read, (1..=many).collect::<Vec<_>>());

    let start = Timestamp::now() - DAY * 300;
    let period = ActivityPeriod::new(start, start + DAY)?;
    let empty = desk.api.ask(requester(OWNER.id()), period).await?;
    desk.work(empty.id).await?;
    assert_eq!(desk.result(empty.id).await?, Some(vec![]));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_account_has_one_open_request_and_three_in_30_days() -> TestResult {
    let desk = Desk::new().await?;
    let nobody = desk.ask().await;
    assert!(matches!(nobody, Err(ActivityRequestError::NoFeed)));
    desk.fixture.record(OWNER, 1, 1).await?;

    for _ in 0..3 {
        let (first, second) = tokio::join!(desk.ask(), desk.ask());
        let (made, refused) = match (first, second) {
            (Ok(made), Err(refused)) | (Err(refused), Ok(made)) => (made, refused),
            other => return Err(format!("not one of two: {other:?}").into()),
        };
        assert!(matches!(refused, ActivityRequestError::Open), "{refused:?}");
        desk.work(made.id).await?;
    }

    let Err(ActivityRequestError::Limit { retry_after }) = desk.ask().await else {
        return Err("the fourth request was made".into());
    };
    let window = ACTIVITY_REQUEST_WINDOW.unsigned_abs();
    assert!(retry_after <= window && retry_after > window - LEASE);
    assert_eq!(desk.requests().await?, 3);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_new_request_closes_an_overdue_one_and_its_late_worker_leaves_nothing() -> TestResult {
    let desk = Desk::new().await?;
    desk.fixture.record(OWNER, 1, 1).await?;
    let old = desk.ask().await?;
    let (place, sealed) = desk.attempt(old.id).await?;
    assert!(desk.job.requests.store_part(place, &sealed).await?);
    desk.made_ago(old.id, REQUEST_DEADLINE).await?;

    assert_eq!(
        desk.state(old.id).await?,
        Some(ActivityRequestState::Failed)
    );
    assert!(!desk.job.requests.finish(old.id, place.result).await?);
    let new = desk.ask().await?;

    assert_eq!(desk.parts().await?, 0);
    let later = PartPlace { number: 1, ..place };
    assert!(!desk.job.requests.store_part(later, &sealed).await?);
    assert!(!desk.job.requests.finish(old.id, place.result).await?);
    assert_eq!(desk.parts().await?, 0);
    desk.work(old.id).await?;
    assert_eq!(desk.notices.sent(), []);

    desk.work(new.id).await?;
    assert_eq!(desk.result(new.id).await?, Some(vec![1]));
    assert_eq!(desk.result(old.id).await?, None);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_entry_that_moves_between_two_pages_comes_once() -> TestResult {
    let desk = Desk::new().await?;
    let days = [OLD_DAYS + 2, OLD_DAYS + 1, OLD_DAYS, 2, 1];
    for (target, days_ago) in (1..).zip(days) {
        desk.fixture.record(OWNER, target, days_ago).await?;
    }
    let archive = desk.fixture.archive().await?;
    let feed = desk.fixture.tables.feed_of(OWNER).await?.ok_or("no feed")?;

    let first = archive
        .stretch(feed, everything(2), async || Ok(()))
        .await?;
    assert_eq!(targets_in(&first), [5, 4]);
    assert_eq!(archive.archive_feeds().await?.entries, 3);

    let mut read = Vec::new();
    let mut before = first.next;
    while let Some(end) = before {
        let mut wanted = everything(2);
        wanted.ids.end = end;
        let page = archive.stretch(feed, wanted, async || Ok(())).await?;
        read.extend(targets_in(&page));
        before = page.next;
    }
    assert_eq!(read, [3, 2, 1]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn entries_of_one_time_come_once_when_a_page_ends_between_them() -> TestResult {
    const SAME_TIME: u128 = 5;
    let desk = Desk::new().await?;
    for target in 1..=SAME_TIME {
        desk.fixture.record(OWNER, target, OLD_DAYS).await?;
    }
    let archive = desk.fixture.archive().await?;
    let feed = desk.fixture.tables.feed_of(OWNER).await?.ok_or("no feed")?;

    for moves in [false, true] {
        let mut read = Vec::new();
        let mut wanted = everything(2);
        loop {
            let page = archive
                .stretch(feed, wanted.clone(), async || Ok(()))
                .await?;
            read.extend(targets_in(&page));
            if moves {
                archive.archive_feeds().await?;
            }
            let Some(next) = page.next else { break };
            wanted.ids.end = next;
        }
        read.sort_unstable();
        assert_eq!(read, (1..=SAME_TIME).collect::<Vec<_>>(), "{moves}");
    }
    assert_eq!(desk.fixture.hot().await?, 0);
    let all = archive
        .stretch(feed, everything(2), async || Ok(()))
        .await?;
    assert_eq!(all.entries.len(), 5);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_result_stays_readable_when_the_data_key_rotates() -> TestResult {
    let desk = Desk::new().await?;
    desk.fixture.record(OWNER, 1, OLD_DAYS).await?;
    let asked = desk.ask().await?;
    desk.work(asked.id).await?;

    desk.fixture.rotate().await?;

    assert_eq!(desk.result(asked.id).await?, Some(vec![1]));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_deletes_requests_results_and_the_key_at_every_point() -> TestResult {
    let desk = Desk::new().await?;
    desk.fixture.record(OWNER, 1, 1).await?;
    let ready = desk.ask().await?;
    desk.work(ready.id).await?;
    let open = desk.ask().await?;
    let (place, sealed) = desk.attempt(open.id).await?;
    assert!(desk.job.requests.store_part(place, &sealed).await?);

    desk.fixture.log.forget(OWNER).await?;

    assert!(!desk.job.requests.store_part(place, &sealed).await?);
    assert!(!desk.job.requests.finish(open.id, place.result).await?);
    desk.work(open.id).await?;
    assert_eq!((desk.requests().await?, desk.parts().await?), (0, 0));
    let keys = desk.fixture.number_of("baukit_activity_feed_keys").await?;
    assert_eq!(keys, 0);
    assert_eq!(desk.result(ready.id).await?, None);
    assert_eq!(desk.notices.sent().len(), 1);
    desk.fixture.record(OWNER, 2, 1).await?;
    assert_eq!(desk.api.list(OWNER.id()).await?, []);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn of_two_workers_one_makes_the_result() -> TestResult {
    let desk = Desk::new().await?;
    desk.fixture.record(OWNER, 1, 1).await?;
    let asked = desk.ask().await?;
    let (slow, sealed) = desk.attempt(asked.id).await?;
    assert!(desk.job.requests.store_part(slow, &sealed).await?);

    desk.work(asked.id).await?;

    assert_eq!(desk.parts().await?, 1);
    let later = PartPlace { number: 1, ..slow };
    assert!(!desk.job.requests.store_part(later, &sealed).await?);
    assert!(!desk.job.requests.finish(asked.id, slow.result).await?);
    assert_eq!(desk.result(asked.id).await?, Some(vec![1]));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_retry_sends_a_notice_that_failed_and_no_second_one() -> TestResult {
    let desk = Desk::new().await?;
    desk.fixture.record(OWNER, 1, 1).await?;
    let asked = desk.ask().await?;

    desk.notices.down.store(true, Ordering::Relaxed);
    assert!(desk.work(asked.id).await.is_err());
    assert!(is_ready(desk.state(asked.id).await?));

    desk.notices.down.store(false, Ordering::Relaxed);
    desk.work(asked.id).await?;
    desk.work(asked.id).await?;
    assert_eq!(desk.notices.sent(), [(OWNER.id(), asked.id)]);
    assert_eq!(desk.result(asked.id).await?, Some(vec![1]));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_request_fails_with_the_last_attempt_and_counts_against_nothing() -> TestResult {
    let desk = Desk::new().await?;
    desk.fixture.record(OWNER, 1, OLD_DAYS).await?;
    desk.fixture.archive().await?.archive_feeds().await?;
    let asked = desk.ask().await?;
    let mut claimed = desk.claim().await?.ok_or("no job")?;

    desk.fixture.store.set_reachable(false);
    assert!(desk.job.handle(&claimed, cancellation()).await.is_err());
    assert_eq!(
        desk.state(asked.id).await?,
        Some(ActivityRequestState::Queued)
    );
    let (place, sealed) = desk.attempt(asked.id).await?;
    assert!(desk.job.requests.store_part(place, &sealed).await?);
    claimed.attempts = claimed.max_attempts;
    assert!(desk.job.handle(&claimed, cancellation()).await.is_err());

    assert_eq!(
        desk.state(asked.id).await?,
        Some(ActivityRequestState::Failed)
    );
    assert_eq!(desk.parts().await?, 0);
    assert_eq!(desk.notices.sent(), []);
    desk.fixture.store.set_reachable(true);
    for _ in 0..3 {
        let next = desk.ask().await?;
        desk.work(next.id).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_result_opens_for_7_days_also_when_no_worker_runs() -> TestResult {
    let desk = Desk::new().await?;
    desk.fixture.record(OWNER, 1, 1).await?;
    let asked = desk.ask().await?;
    desk.work(asked.id).await?;
    let Some(ActivityRequestState::Ready { expires_at }) = desk.state(asked.id).await? else {
        return Err("not ready".into());
    };
    let left = Timestamp::now().duration_until(expires_at);
    assert!(left <= ACTIVITY_RESULT_LIFE && left > ACTIVITY_RESULT_LIFE - DAY);

    desk.expire(asked.id).await?;

    assert_eq!(desk.result(asked.id).await?, None);
    let expired = Some(ActivityRequestState::Expired);
    assert_eq!(desk.state(asked.id).await?, expired);
    assert_eq!(desk.parts().await?, 1);
    desk.purge_now().await?;
    assert_eq!(desk.parts().await?, 0);
    assert_eq!(desk.state(asked.id).await?, expired);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_purge_closes_overdue_requests_and_keeps_open_ones() -> TestResult {
    let desk = Desk::new().await?;
    desk.fixture.record(OWNER, 1, 1).await?;
    let asked = desk.ask().await?;
    let (place, sealed) = desk.attempt(asked.id).await?;
    assert!(desk.job.requests.store_part(place, &sealed).await?);

    desk.purge(Timestamp::now() + REQUEST_DEADLINE)
        .await
        .map_err(|error| error.to_string())?;
    assert_eq!(desk.parts().await?, 1, "a clock ahead deleted a part");

    desk.made_ago(asked.id, REQUEST_DEADLINE).await?;
    desk.purge_now().await?;
    assert_eq!(desk.parts().await?, 0);
    assert!(!desk.job.requests.finish(asked.id, place.result).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_purge_deletes_a_request_in_the_moment_it_stops_to_count() -> TestResult {
    let desk = Desk::new().await?;
    desk.fixture.record(OWNER, 1, 1).await?;
    let asked = desk.ask().await?;
    desk.work(asked.id).await?;
    let end = Timestamp::from_microsecond(Timestamp::now().as_microsecond())?;
    let created_at = end - ACTIVITY_REQUEST_WINDOW;
    desk.made_at(asked.id, created_at).await?;
    let state = StoredState::Ready { expires_at: end }.at(created_at, end);
    let made = ActivityRequest {
        created_at,
        state,
        ..asked
    };

    for (now, counts) in [(end - MICROSECOND, true), (end, false)] {
        assert_eq!(admit(&[made; 3], now).is_err(), counts);
        assert_eq!(!listed(vec![made], now).is_empty(), counts);
        desk.purge(now).await.map_err(|error| error.to_string())?;
        assert_eq!(desk.requests().await? == 1, counts);
    }
    assert_eq!(desk.parts().await?, 0);
    Ok(())
}
