{% if not context.auth_enabled %}use baukit_core::error_text::database_error_without_values;
use baukit_runtime::answer_limit::{ANSWER_LIMIT, answered_on};
use baukit_suite::platform::{ErasureRequested, PlatformEventKind, PostgresEntitlementCache};
{% endif %}use baukit_suite::platform::{
    EventContext, PlatformError, PlatformEvent, PlatformEventHandler, Unprepared,
};
{% if not context.auth_enabled %}use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
{% endif %}
use {{ context.app_crate }}_ports::PlatformEvents;

pub struct ProductPlatformHandler<E>(pub E);

impl<E: PlatformEvents> PlatformEventHandler for ProductPlatformHandler<E> {
    type Prepared = Unprepared;
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
{% if not context.auth_enabled %}        if let PlatformEventKind::ErasureRequested(request) = event.kind() {
            let connection = context.postgres().ok_or(PlatformError::Unavailable)?;
            return erase_subject(request, connection).await;
        }
{% endif %}        self.0.handle(event, context).await
    }
}{% if not context.auth_enabled %}

const SUBJECT_LOCK_IDS: &str = "SELECT DISTINCT hashtextextended('platform-erasure:' || subject, 0) AS lock_id FROM unnest($1::text[]) AS subject ORDER BY lock_id";
const SUBJECT_ERASED: &str = "SELECT EXISTS(SELECT 1 FROM platform_erasures WHERE subject_digest = sha256(convert_to($1, 'UTF8')))";

/// Locks `subjects` until the transaction of `connection` ends, and returns those the hub asked to
/// erase. A running erasure ends first, and a later one waits and then deletes what this
/// transaction wrote.
///
/// Call it on `context.postgres()` before a [`PlatformEvents`] handler writes rows about people.
/// Name everyone of the event in one call, before any other lock. Skip the returned people and
/// write the others. The rows also need a delete in `erase_subject`.
pub async fn lock_and_find_erased<'a>(
    connection: &mut PgConnection,
    subjects: &[&'a str],
) -> Result<Vec<&'a str>, PlatformError> {
    let lock_ids: Vec<i64> = sqlx::query_scalar(SUBJECT_LOCK_IDS)
        .bind(subjects)
        .fetch_all(&mut *connection)
        .await
        .map_err(|error| storage(&error))?;
    for lock_id in lock_ids {
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(lock_id)
            .execute(&mut *connection)
            .await
            .map_err(|error| storage(&error))?;
    }
    let mut erased = Vec::new();
    for &subject in subjects {
        if erased_in(subject, connection).await? {
            erased.push(subject);
        }
    }
    Ok(erased)
}

/// The platform erasure handler. Deletes the subject's rows and records the erasure for the fence
/// and the hub report, all in the receipt transaction. Add a delete for each table in which the
/// product keeps rows about people.
async fn erase_subject(
    request: &ErasureRequested,
    connection: &mut PgConnection,
) -> Result<(), PlatformError> {
    lock_and_find_erased(connection, &[&request.suite_subject]).await?;
    PostgresEntitlementCache::forget_in_transaction(&request.suite_subject, connection).await?;
    sqlx::query(
        "INSERT INTO platform_erasures(erasure_id, subject_digest) VALUES($1, sha256(convert_to($2, 'UTF8'))) ON CONFLICT (erasure_id) DO NOTHING",
    )
    .bind(request.erasure_id)
    .bind(&request.suite_subject)
    .execute(connection)
    .await
    .map_err(|error| storage(&error))?;
    Ok(())
}

async fn erased_in(subject: &str, connection: &mut PgConnection) -> Result<bool, PlatformError> {
    sqlx::query_scalar(SUBJECT_ERASED)
        .bind(subject)
        .fetch_one(connection)
        .await
        .map_err(|error| storage(&error))
}

fn storage(error: &sqlx::Error) -> PlatformError {
    tracing::warn!(
        error = database_error_without_values(error),
        message = "platform erasure storage failed"
    );
    PlatformError::Unavailable
}

fn entitlement_subject(event: &PlatformEvent) -> Option<&str> {
    match event.kind() {
        PlatformEventKind::EntitlementsChanged(changed) => Some(&changed.suite_subject),
        _ => None,
    }
}

/// Acknowledges entitlement events for erased subjects without pulling or storing a snapshot.
/// It wraps the whole handler, so the check runs before `EntitlementEventHandler::prepare_at`.
pub struct ErasedSubjectFilter<H> {
    pool: PgPool,
    inner: H,
}

impl<H> ErasedSubjectFilter<H> {
    pub fn new(pool: PgPool, inner: H) -> Self {
        Self { pool, inner }
    }
}

/// The prepared form of [`ErasedSubjectFilter`]: skip an erased subject, or apply the pull after
/// checking the fence again in the receipt transaction.
pub enum Fenced<P> {
    Erased,
    Pulled(P),
}

impl<P: PlatformEventHandler> PlatformEventHandler for Fenced<P> {
    type Prepared = Unprepared;
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        let Self::Pulled(prepared) = self else {
            return Ok(());
        };
        if erased_in_receipt(event, context).await? {
            return Ok(());
        }
        prepared.handle(event, context).await
    }
}

async fn erased_in_receipt(
    event: &PlatformEvent,
    context: &mut EventContext<'_>,
) -> Result<bool, PlatformError> {
    match (entitlement_subject(event), context.postgres()) {
        (Some(subject), Some(connection)) => Ok(!lock_and_find_erased(connection, &[subject])
            .await?
            .is_empty()),
        _ => Ok(false),
    }
}

impl<H: PlatformEventHandler> PlatformEventHandler for ErasedSubjectFilter<H> {
    type Prepared = Fenced<H::Prepared>;
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn prepare(
        &self,
        event: &PlatformEvent,
    ) -> Result<Option<Self::Prepared>, PlatformError> {
        self.prepare_at(event, jiff::Timestamp::now()).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn prepare_at(
        &self,
        event: &PlatformEvent,
        now: jiff::Timestamp,
    ) -> Result<Option<Self::Prepared>, PlatformError> {
        if let Some(subject) = entitlement_subject(event) {
            let mut connection = self.pool.acquire().await.map_err(|error| storage(&error))?;
            if erased_in(subject, &mut connection).await? {
                return Ok(Some(Fenced::Erased));
            }
        }
        Ok(self.inner.prepare_at(event, now).await?.map(Fenced::Pulled))
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        if erased_in_receipt(event, context).await? {
            return Ok(());
        }
        self.inner.handle(event, context).await
    }
}

/// Erasures waiting for their hub report, and the fence rows the receipt purge removes.
#[derive(Clone)]
pub struct PostgresPlatformErasures {
    pool: PgPool,
}

impl PostgresPlatformErasures {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Whether the hub asked this product to erase `subject`. Check it before read-through
    /// entitlement calls, so a read does not ask the hub about an erased subject. The erasure can
    /// commit while the read runs, so call [`Self::forget_if_erased`] after it.
    pub async fn is_erased(&self, subject: &str) -> Result<bool, PlatformError> {
        let mut connection = self.pool.acquire().await.map_err(|error| storage(&error))?;
        erased_in(subject, &mut connection).await
    }

    /// Deletes the entitlement rows that a read stored while the hub erased `subject`, and returns
    /// whether the subject is erased. Call it after a read-through entitlement call, and drop the
    /// answer of that call when it returns `true`.
    pub async fn forget_if_erased(&self, subject: &str) -> Result<bool, PlatformError> {
        let mut transaction = self.pool.begin().await.map_err(|error| storage(&error))?;
        let erased = !lock_and_find_erased(&mut transaction, &[subject])
            .await?
            .is_empty();
        if erased {
            PostgresEntitlementCache::forget_in_transaction(subject, &mut transaction).await?;
        }
        transaction
            .commit()
            .await
            .map_err(|error| storage(&error))?;
        Ok(erased)
    }

    /// The oldest erasures not yet reported to the hub.
    pub async fn unreported(&self, limit: u32) -> Result<Vec<Uuid>, PlatformError> {
        let unreported = sqlx::query_scalar(
            "SELECT erasure_id FROM platform_erasures WHERE reported_at IS NULL ORDER BY erased_at LIMIT $1",
        )
        .bind(i64::from(limit));
        answered_on(&self.pool, ANSWER_LIMIT, async |connection| {
            unreported.fetch_all(connection).await
        })
        .await
        .map_err(|error| storage(&error))
    }

    pub async fn mark_reported(&self, erasure_id: Uuid) -> Result<(), PlatformError> {
        let reported =
            sqlx::query("UPDATE platform_erasures SET reported_at = now() WHERE erasure_id = $1")
                .bind(erasure_id);
        answered_on(&self.pool, ANSWER_LIMIT, async |connection| {
            reported.execute(connection).await
        })
        .await
        .map_err(|error| storage(&error))?;
        Ok(())
    }

    /// Deletes up to `limit` reported erasures older than `cutoff`. Unreported rows stay.
    pub async fn purge_reported_before(
        &self,
        cutoff: jiff::Timestamp,
        limit: u32,
    ) -> Result<u64, PlatformError> {
        let expired = sqlx::query(
            "DELETE FROM platform_erasures WHERE erasure_id IN (SELECT erasure_id FROM platform_erasures WHERE reported_at < $1 ORDER BY reported_at LIMIT $2)",
        )
        .bind(jiff_sqlx::Timestamp::from(cutoff))
        .bind(i64::from(limit));
        let result = answered_on(&self.pool, ANSWER_LIMIT, async |connection| {
            expired.execute(connection).await
        })
        .await
        .map_err(|error| storage(&error))?;
        Ok(result.rows_affected())
    }
}{% endif %}
