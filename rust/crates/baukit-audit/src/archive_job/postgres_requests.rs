//! The requests of an account for its archived activity, as the API reads and writes them.

use std::error::Error;

use baukit_credential_vault::managed::{KeyRingStore, ManagedKeys, PostgresKeyRingStore};
use baukit_jobs::{NewJob, PostgresJobStore};
use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlxTimestamp, ToSqlx as _};
use sqlx::{PgConnection, PgPool, Row as _, postgres::PgRow};
use uuid::Uuid;

use super::{
    postgres_activity::resolve,
    postgres_feed_keys::FeedKeys,
    postgres_request_work::fail_overdue_of,
    request_job::{ACTIVITY_REQUEST_JOB_TYPE, MAX_ATTEMPTS, payload_of},
    request_part::{PartPlace, open_part},
};
use crate::{
    ACTIVITY_RETENTION, ActivityError, ActivityPeriod, ActivityRequest, ActivityRequestError,
    ActivityRequestState, ActivityRequester, ActivityRequests, ActivityResultPage, AuditAction,
    TransactionalAuditEvents,
    activity::{StoredState, admit, listed},
};

/// [`ActivityRequests`] on the tables of the reference migrations.
///
/// `events` records each request as [`AuditAction::OwnDataExported`], in the transaction of the request.
#[derive(Clone)]
pub struct PostgresActivityRequests<E, K = PostgresKeyRingStore> {
    pool: PgPool,
    keys: FeedKeys<K>,
    events: E,
    jobs: PostgresJobStore,
}

impl<E, K> PostgresActivityRequests<E, K>
where
    E: TransactionalAuditEvents,
    K: KeyRingStore + 'static,
{
    /// `ring` is the one of [`ActivityArchive`](crate::ActivityArchive), and a worker with an
    /// [`ActivityRequestJob`](crate::ActivityRequestJob) reads `jobs`.
    #[must_use]
    pub fn new(pool: PgPool, ring: ManagedKeys<K>, events: E, jobs: PostgresJobStore) -> Self {
        Self {
            keys: FeedKeys::new(pool.clone(), ring),
            pool,
            events,
            jobs,
        }
    }
}

impl<E, K> ActivityRequests for PostgresActivityRequests<E, K>
where
    E: TransactionalAuditEvents,
    K: KeyRingStore + 'static,
{
    async fn ask(
        &self,
        requester: ActivityRequester<'_>,
        period: ActivityPeriod,
    ) -> Result<ActivityRequest, ActivityRequestError> {
        let mut transaction = self.events.begin(&self.pool).await.map_err(store)?;
        let feed = lock_feed(&mut transaction, requester.account)
            .await?
            .ok_or(ActivityRequestError::NoFeed)?;
        fail_overdue_of(&mut transaction, feed)
            .await
            .map_err(ActivityError::from)?;
        let (now, made) = requests_of(&mut transaction, requester.account).await?;
        admit(&made, now)?;
        let request = ActivityRequest {
            id: Uuid::new_v4(),
            period,
            created_at: now,
            state: ActivityRequestState::Queued,
        };
        insert(&mut transaction, feed, &request).await?;
        let export = AuditAction::OwnDataExported {
            account: requester.subject,
            request_id: request.id,
        };
        self.events
            .record_in(&mut transaction, export, now)
            .await
            .map_err(store)?;
        let job = NewJob::new(
            ACTIVITY_REQUEST_JOB_TYPE,
            payload_of(request.id),
            MAX_ATTEMPTS,
        )
        .idempotency_key(request.id.to_string());
        self.jobs
            .enqueue_in_transaction(&mut transaction, job)
            .await
            .map_err(store)?;
        transaction.commit().await.map_err(ActivityError::from)?;
        Ok(request)
    }

    async fn list(&self, account: Uuid) -> Result<Vec<ActivityRequest>, ActivityError> {
        let mut connection = self.pool.acquire().await?;
        let (now, made) = requests_of(&mut connection, account).await?;
        Ok(listed(made, now))
    }

    async fn read(
        &self,
        account: Uuid,
        request: Uuid,
        number: u32,
    ) -> Result<Option<ActivityResultPage>, ActivityError> {
        let Some(part) = self.part(account, request, number).await? else {
            return Ok(None);
        };
        let feed = part.place.feed;
        let mut opened = self.keys.load(&[feed]).await.map_err(store)?;
        if let Some(error) = opened.unopened.remove(&feed) {
            return Err(store(error));
        }
        let Some(key) = opened.keys.remove(&feed) else {
            return Ok(None);
        };
        let entries = open_part(part.place, &key, &part.sealed)
            .map_err(|_| ActivityError::Corrupt("a part of a result does not open"))?;
        let entries = entries.into_iter().map(|entry| (entry.id, entry)).collect();
        let oldest = baukit_core::maintenance::cutoff(part.now, ACTIVITY_RETENTION);
        Ok(Some(ActivityResultPage {
            entries: resolve(&self.pool, entries, oldest).await.map_err(store)?,
            next: if part.more {
                number.checked_add(1)
            } else {
                None
            },
        }))
    }
}

struct StoredPart {
    place: PartPlace,
    sealed: Vec<u8>,
    more: bool,
    now: Timestamp,
}

impl<E, K> PostgresActivityRequests<E, K> {
    async fn part(
        &self,
        account: Uuid,
        request: Uuid,
        number: u32,
    ) -> Result<Option<StoredPart>, ActivityError> {
        let row: Option<(Uuid, Uuid, Vec<u8>, bool, SqlxTimestamp)> = sqlx::query_as(
            "SELECT request.feed, part.result, part.sealed, \
                    EXISTS (SELECT 1 FROM baukit_activity_request_parts AS later \
                            WHERE later.request = part.request AND later.result = part.result \
                              AND later.part = part.part + 1), \
                    clock_timestamp() \
             FROM baukit_activity_feeds AS feed \
             JOIN baukit_activity_requests AS request ON request.feed = feed.feed \
             JOIN baukit_activity_request_parts AS part \
               ON part.request = request.id AND part.result = request.result \
             WHERE feed.owner_kind = 'account' AND feed.owner_id = $1 AND request.id = $2 \
               AND part.part = $3 AND request.state = 'ready' \
               AND request.expires_at > clock_timestamp()",
        )
        .bind(account)
        .bind(request)
        .bind(i64::from(number))
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(feed, result, sealed, more, now)| StoredPart {
            place: PartPlace {
                feed,
                request,
                result,
                number,
            },
            sealed,
            more,
            now: now.to_jiff(),
        }))
    }
}

/// Makes the requests of one account wait for each other, so two at once cannot pass the limit.
async fn lock_feed(
    connection: &mut PgConnection,
    account: Uuid,
) -> Result<Option<Uuid>, ActivityError> {
    Ok(sqlx::query_scalar(
        "SELECT feed FROM baukit_activity_feeds \
         WHERE owner_kind = 'account' AND owner_id = $1 FOR NO KEY UPDATE",
    )
    .bind(account)
    .fetch_optional(connection)
    .await?)
}

/// The stored requests of `account` and the time of the database after it saw them. A purge that ended before
/// had an earlier clock, so it deleted no request that counts at that time.
async fn requests_of(
    connection: &mut PgConnection,
    account: Uuid,
) -> Result<(Timestamp, Vec<ActivityRequest>), ActivityError> {
    let rows = sqlx::query(
        "SELECT request.id, request.period_start, request.period_end, request.state, \
                request.created_at, request.expires_at \
         FROM baukit_activity_feeds AS feed \
         JOIN baukit_activity_requests AS request ON request.feed = feed.feed \
         WHERE feed.owner_kind = 'account' AND feed.owner_id = $1",
    )
    .bind(account)
    .fetch_all(&mut *connection)
    .await?;
    let now: SqlxTimestamp = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(connection)
        .await?;
    let now = now.to_jiff();
    let requests = rows
        .iter()
        .map(|row| request_from_row(row, now))
        .collect::<Result<_, _>>()?;
    Ok((now, requests))
}

fn request_from_row(row: &PgRow, now: Timestamp) -> Result<ActivityRequest, ActivityError> {
    let at = |column: &str| {
        row.try_get::<SqlxTimestamp, _>(column)
            .map(SqlxTimestamp::to_jiff)
    };
    let created_at = at("created_at")?;
    let expires_at = row.try_get::<Option<SqlxTimestamp>, _>("expires_at")?;
    let state = stored_state(&row.try_get::<String, _>("state")?, expires_at)?;
    Ok(ActivityRequest {
        id: row.try_get("id")?,
        period: ActivityPeriod::new(at("period_start")?, at("period_end")?)
            .map_err(|_| ActivityError::Corrupt("the period of a request is out of range"))?,
        created_at,
        state: state.at(created_at, now),
    })
}

pub(super) fn stored_state(
    state: &str,
    expires_at: Option<SqlxTimestamp>,
) -> Result<StoredState, ActivityError> {
    match (state, expires_at) {
        ("queued", None) => Ok(StoredState::Queued),
        ("failed", None) => Ok(StoredState::Failed),
        ("ready", Some(expires_at)) => Ok(StoredState::Ready {
            expires_at: expires_at.to_jiff(),
        }),
        _ => Err(ActivityError::Corrupt("the state of a request is unknown")),
    }
}

async fn insert(
    connection: &mut PgConnection,
    feed: Uuid,
    request: &ActivityRequest,
) -> Result<(), ActivityError> {
    sqlx::query(
        "INSERT INTO baukit_activity_requests \
           (id, feed, period_start, period_end, state, created_at) \
         VALUES ($1, $2, $3, $4, 'queued', $5)",
    )
    .bind(request.id)
    .bind(feed)
    .bind(request.period.from().to_sqlx())
    .bind(request.period.to().to_sqlx())
    .bind(request.created_at.to_sqlx())
    .execute(connection)
    .await?;
    Ok(())
}

fn store(error: impl Error + Send + Sync + 'static) -> ActivityError {
    ActivityError::Store(Box::new(error))
}
