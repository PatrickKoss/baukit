use std::num::{NonZeroU32, NonZeroU64};

use baukit_core::{
    maintenance::cutoff,
    pagination::{Page, PageParams},
};
use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlxTimestamp, ToSqlx as _};
use sha2::{Digest as _, Sha256};
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder, Row as _, postgres::PgRow};
use uuid::Uuid;

use super::{
    ACTIVITY_RETENTION, ActivityAction, ActivityActor, ActivityDecision, ActivityEntry,
    ActivityError, ActivityFilter, ActivityLog, FeedOwner, NewActivity, RecordedActor,
    TransactionalActivityLog, ViaFilter,
    entry::{Draft, MergeRange, Subject},
    filter::PageQuery,
};
use crate::{Code, Outcome, Via};

const LOCK_DOMAIN: &[u8] = b"baukit-audit/activity-merge/v1";
/// A page that takes longer than 2 s fails instead of holding a connection.
///
/// For a filter that matches little, the planner prefers to collect every match and sort. Without
/// that choice it walks the primary key and stops at a full page, whatever the statistics say.
pub(super) const BEGIN_LIST: &str =
    "BEGIN READ ONLY; SET LOCAL statement_timeout = '2s'; SET LOCAL enable_sort = off";

/// [`ActivityLog`] on the `baukit_activity_*` tables.
#[derive(Clone, Debug)]
pub struct PostgresActivityLog {
    pool: PgPool,
}

impl PostgresActivityLog {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl ActivityLog for PostgresActivityLog {
    async fn record<A: ActivityAction>(
        &self,
        activity: NewActivity<A>,
        at: Timestamp,
    ) -> Result<(), ActivityError> {
        let mut transaction = self.pool.begin().await?;
        self.record_in(&mut transaction, activity, at).await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn list(
        &self,
        owner: FeedOwner,
        filter: &ActivityFilter,
        page: &PageParams,
    ) -> Result<Page<ActivityEntry>, ActivityError> {
        let query = PageQuery::new(owner, filter, page)?;
        let mut transaction = self.pool.begin_with(BEGIN_LIST).await?;
        let rows = page_statement(owner, &query)?
            .build()
            .fetch_all(&mut *transaction)
            .await?;
        transaction.commit().await?;
        let entries = rows.iter().map(entry_from_row).collect::<Result<_, _>>()?;
        query.page_of(entries)
    }

    async fn forget(&self, owner: FeedOwner) -> Result<bool, ActivityError> {
        let mut connection = self.pool.acquire().await?;
        self.forget_in(&mut connection, owner).await
    }

    async fn delete_expired(
        &self,
        now: Timestamp,
        limit: NonZeroU32,
    ) -> Result<u64, ActivityError> {
        Ok(sqlx::query(
            "WITH batch AS MATERIALIZED ( \
               SELECT feed, id FROM baukit_activity_entries WHERE occurred_at < $1 \
               LIMIT $2 FOR UPDATE SKIP LOCKED) \
             DELETE FROM baukit_activity_entries e USING batch \
             WHERE e.feed = batch.feed AND e.id = batch.id",
        )
        .bind(cutoff(now, ACTIVITY_RETENTION).to_sqlx())
        .bind(i64::from(limit.get()))
        .execute(&self.pool)
        .await?
        .rows_affected())
    }
}

impl TransactionalActivityLog for PostgresActivityLog {
    async fn record_in<A: ActivityAction>(
        &self,
        connection: &mut PgConnection,
        activity: NewActivity<A>,
        at: Timestamp,
    ) -> Result<(), ActivityError> {
        let draft = Draft::new(&activity, at)?;
        let actor_feed = match draft.subject.actor {
            ActivityActor::Member(account) => {
                Some(feed_in(connection, FeedOwner::Account(account), None, &draft).await?)
            }
            ActivityActor::Owner | ActivityActor::Support | ActivityActor::System => None,
        };
        let lock = draft.merges.map(|_| merge_lock(&draft));
        let feed = feed_in(connection, draft.owner, lock, &draft).await?;
        let counted = match draft.merges {
            Some(range) => count_repeat(connection, feed, actor_feed, &draft, range).await?,
            None => false,
        };
        if !counted {
            insert_entry(connection, feed, actor_feed, &draft).await?;
        }
        Ok(())
    }

    async fn forget_in(
        &self,
        connection: &mut PgConnection,
        owner: FeedOwner,
    ) -> Result<bool, ActivityError> {
        let deleted = sqlx::query(
            "DELETE FROM baukit_activity_feeds WHERE owner_kind = $1 AND owner_id = $2",
        )
        .bind(owner.kind())
        .bind(owner.id())
        .execute(&mut *connection)
        .await?
        .rows_affected();
        Ok(deleted > 0)
    }
}

/// The owner's feed, created on first use. With `lock` it also takes that transaction lock, in the
/// same round trip. The statement after it then sees what the previous holder committed.
async fn feed_in(
    connection: &mut PgConnection,
    owner: FeedOwner,
    lock: Option<i64>,
    draft: &Draft,
) -> Result<Uuid, ActivityError> {
    if let Some(feed) = find_feed(connection, owner, lock).await? {
        return Ok(feed);
    }
    sqlx::query(
        "INSERT INTO baukit_activity_feeds (feed, owner_kind, owner_id, created_at) \
         VALUES ($1, $2, $3, $4) ON CONFLICT (owner_kind, owner_id) DO NOTHING",
    )
    .bind(Uuid::new_v4())
    .bind(owner.kind())
    .bind(owner.id())
    .bind(draft.occurred_at.to_sqlx())
    .execute(&mut *connection)
    .await?;
    find_feed(connection, owner, lock)
        .await?
        .ok_or_else(|| sqlx::Error::RowNotFound.into())
}

async fn find_feed(
    connection: &mut PgConnection,
    owner: FeedOwner,
    lock: Option<i64>,
) -> Result<Option<Uuid>, ActivityError> {
    let query = match lock {
        Some(lock) => sqlx::query(
            "SELECT feed, pg_advisory_xact_lock($3) FROM baukit_activity_feeds \
             WHERE owner_kind = $1 AND owner_id = $2",
        )
        .bind(owner.kind())
        .bind(owner.id())
        .bind(lock),
        None => sqlx::query(
            "SELECT feed FROM baukit_activity_feeds WHERE owner_kind = $1 AND owner_id = $2",
        )
        .bind(owner.kind())
        .bind(owner.id()),
    };
    let row = query.fetch_optional(&mut *connection).await?;
    Ok(row.map(|row| row.try_get("feed")).transpose()?)
}

/// Raises the count of the newest entry that `draft` repeats. Returns whether there was one.
async fn count_repeat(
    connection: &mut PgConnection,
    feed: Uuid,
    actor_feed: Option<Uuid>,
    draft: &Draft,
    range: MergeRange,
) -> Result<bool, ActivityError> {
    let subject = &draft.subject;
    let (via, via_id) = via_columns(subject.via);
    let updated = sqlx::query(
        "UPDATE baukit_activity_entries SET item_count = item_count + $4 \
         WHERE feed = $1 AND id = ( \
           SELECT id FROM baukit_activity_entries \
           WHERE feed = $1 AND id >= $2 AND id < $3 AND target_id = $5 AND target_kind = $6 \
             AND action = $7 AND outcome = $8 AND actor_kind = $9 \
             AND actor_feed IS NOT DISTINCT FROM $10 AND via = $11 \
             AND via_id IS NOT DISTINCT FROM $12 AND decision IS NULL \
           ORDER BY id DESC LIMIT 1)",
    )
    .bind(feed)
    .bind(range.first)
    .bind(range.end)
    .bind(draft.count)
    .bind(subject.target_id)
    .bind(subject.target_kind.as_ref().map(Code::as_str))
    .bind(subject.action.as_str())
    .bind(outcome_column(subject.outcome))
    .bind(actor_column(subject.actor))
    .bind(actor_feed)
    .bind(via)
    .bind(via_id)
    .execute(&mut *connection)
    .await?
    .rows_affected();
    Ok(updated > 0)
}

async fn insert_entry(
    connection: &mut PgConnection,
    feed: Uuid,
    actor_feed: Option<Uuid>,
    draft: &Draft,
) -> Result<(), ActivityError> {
    let subject = &draft.subject;
    let (via, via_id) = via_columns(subject.via);
    let (decision, pending_action) = decision_columns(subject.decision);
    sqlx::query(
        "INSERT INTO baukit_activity_entries (feed, id, occurred_at, action, outcome, actor_kind, \
         actor_feed, via, via_id, target_kind, target_id, item_count, decision, \
         pending_action_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
    )
    .bind(feed)
    .bind(draft.id)
    .bind(draft.occurred_at.to_sqlx())
    .bind(subject.action.as_str())
    .bind(outcome_column(subject.outcome))
    .bind(actor_column(subject.actor))
    .bind(actor_feed)
    .bind(via)
    .bind(via_id)
    .bind(subject.target_kind.as_ref().map(Code::as_str))
    .bind(subject.target_id)
    .bind(draft.count)
    .bind(decision)
    .bind(pending_action)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Holds only the filters that are set. With `$n IS NULL OR ...` the generic plan of a prepared
/// statement reads the whole period.
pub(super) fn page_statement(
    owner: FeedOwner,
    query: &PageQuery<'_>,
) -> Result<QueryBuilder<Postgres>, ActivityError> {
    let mut statement = QueryBuilder::new(
        "SELECT e.id, e.occurred_at, e.action, e.outcome, e.actor_kind, e.via, e.via_id, \
         e.target_kind, e.target_id, e.item_count, e.decision, e.pending_action_id, \
         (SELECT m.owner_id FROM baukit_activity_feeds m WHERE m.feed = e.actor_feed) AS member \
         FROM baukit_activity_entries e \
         WHERE e.feed = (SELECT f.feed FROM baukit_activity_feeds f WHERE f.owner_kind = ",
    );
    statement
        .push_bind(owner.kind())
        .push(" AND f.owner_id = ")
        .push_bind(owner.id())
        .push(") AND e.id >= ")
        .push_bind(query.first)
        .push(" AND e.id < ")
        .push_bind(query.end);
    let filter = query.filter;
    if !filter.actions.is_empty() {
        let actions: Vec<String> = filter.actions.iter().cloned().map(String::from).collect();
        statement
            .push(" AND e.action = ANY (")
            .push_bind(actions)
            .push(")");
    }
    match filter.via {
        Some(ViaFilter::OwnSession) => {
            statement.push(" AND e.actor_kind = 'self' AND e.via = 'session'");
        }
        Some(ViaFilter::Credential(id)) => {
            statement.push(" AND e.via_id = ").push_bind(id);
        }
        None => {}
    }
    if let Some(target_id) = filter.target_id {
        statement.push(" AND e.target_id = ").push_bind(target_id);
    }
    statement
        .push(" ORDER BY e.id DESC LIMIT ")
        .push_bind(query.fetch_limit()?);
    Ok(statement)
}

fn entry_from_row(row: &PgRow) -> Result<ActivityEntry, ActivityError> {
    let actor = match (row.try_get("actor_kind")?, row.try_get("member")?) {
        ("self", _) => RecordedActor::Owner,
        ("member", Some(account)) => RecordedActor::Member(account),
        ("member", None) => RecordedActor::FormerMember,
        ("support", _) => RecordedActor::Support,
        ("system", _) => RecordedActor::System,
        _ => return Err(UNKNOWN_ACTOR),
    };
    Ok(EntryColumns::read(row)?.into_entry(actor))
}

pub(crate) const UNKNOWN_ACTOR: ActivityError = ActivityError::Corrupt("unknown actor");

/// An entry without its actor.
pub(crate) struct EntryColumns {
    pub(crate) id: Uuid,
    pub(crate) occurred_at: Timestamp,
    pub(crate) action: Code,
    pub(crate) outcome: Outcome,
    pub(crate) via: Via,
    pub(crate) target_kind: Option<Code>,
    pub(crate) target_id: Option<Uuid>,
    pub(crate) count: NonZeroU64,
    pub(crate) decision: Option<ActivityDecision>,
}

impl EntryColumns {
    pub(crate) fn read(row: &PgRow) -> Result<Self, ActivityError> {
        let occurred_at: SqlxTimestamp = row.try_get("occurred_at")?;
        let count: i64 = row.try_get("item_count")?;
        Ok(Self {
            id: row.try_get("id")?,
            occurred_at: occurred_at.to_jiff(),
            action: stored_code(row.try_get("action")?)?,
            outcome: match row.try_get("outcome")? {
                "succeeded" => Outcome::Succeeded,
                "denied" => Outcome::Denied,
                _ => return Err(ActivityError::Corrupt("unknown outcome")),
            },
            via: match (row.try_get("via")?, row.try_get("via_id")?) {
                ("session", None) => Via::Session,
                ("api_token", Some(token)) => Via::ApiToken(token),
                ("oauth_client", Some(grant)) => Via::OauthClient(grant),
                ("system", None) => Via::System,
                _ => return Err(ActivityError::Corrupt("unknown credential")),
            },
            target_kind: row
                .try_get::<Option<&str>, _>("target_kind")?
                .map(stored_code)
                .transpose()?,
            target_id: row.try_get("target_id")?,
            count: u64::try_from(count)
                .ok()
                .and_then(NonZeroU64::new)
                .ok_or(ActivityError::Corrupt("count is not positive"))?,
            decision: match (row.try_get("decision")?, row.try_get("pending_action_id")?) {
                (None, None) => None,
                (Some("approved"), Some(id)) => Some(ActivityDecision::Approved(id)),
                (Some("rejected"), Some(id)) => Some(ActivityDecision::Rejected(id)),
                _ => return Err(ActivityError::Corrupt("unknown decision")),
            },
        })
    }

    pub(crate) fn into_entry(self, actor: RecordedActor) -> ActivityEntry {
        ActivityEntry {
            id: self.id,
            occurred_at: self.occurred_at,
            action: self.action,
            outcome: self.outcome,
            actor,
            via: self.via,
            target_kind: self.target_kind,
            target_id: self.target_id,
            count: self.count,
            decision: self.decision,
        }
    }
}

fn stored_code(value: &str) -> Result<Code, ActivityError> {
    Code::new(value).map_err(|_| ActivityError::Corrupt("invalid code"))
}

const fn outcome_column(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Succeeded => "succeeded",
        Outcome::Denied => "denied",
    }
}

const fn actor_column(actor: ActivityActor) -> &'static str {
    match actor {
        ActivityActor::Owner => "self",
        ActivityActor::Member(_) => "member",
        ActivityActor::Support => "support",
        ActivityActor::System => "system",
    }
}

const fn via_columns(via: Via) -> (&'static str, Option<Uuid>) {
    match via {
        Via::Session => ("session", None),
        Via::ApiToken(token) => ("api_token", Some(token)),
        Via::OauthClient(grant) => ("oauth_client", Some(grant)),
        Via::System => ("system", None),
    }
}

const fn decision_columns(
    decision: Option<ActivityDecision>,
) -> (Option<&'static str>, Option<Uuid>) {
    match decision {
        Some(ActivityDecision::Approved(id)) => (Some("approved"), Some(id)),
        Some(ActivityDecision::Rejected(id)) => (Some("rejected"), Some(id)),
        None => (None, None),
    }
}

/// The advisory lock that puts writers of one repeat in a row.
fn merge_lock(draft: &Draft) -> i64 {
    let Subject {
        actor,
        via,
        action,
        target_kind,
        target_id,
        outcome,
        decision: _,
    } = &draft.subject;
    let member = match actor {
        ActivityActor::Member(account) => Some(*account),
        ActivityActor::Owner | ActivityActor::Support | ActivityActor::System => None,
    };
    let (via, via_id) = via_columns(*via);
    let texts = [
        draft.owner.kind(),
        actor_column(*actor),
        via,
        action.as_str(),
        target_kind.as_ref().map_or("", Code::as_str),
        outcome_column(*outcome),
    ];
    let ids = [Some(draft.owner.id()), member, via_id, *target_id];
    let mut hash = Sha256::new();
    hash.update(LOCK_DOMAIN);
    for text in texts {
        hash.update(text);
        hash.update([0]);
    }
    for id in ids {
        hash.update(id.unwrap_or(Uuid::nil()).as_bytes());
    }
    let [a, b, c, d, e, f, g, h, ..] = <[u8; 32]>::from(hash.finalize());
    i64::from_be_bytes([a, b, c, d, e, f, g, h])
}
