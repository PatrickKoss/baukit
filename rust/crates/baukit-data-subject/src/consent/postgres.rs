use baukit_audit::{
    AuditAction, Code, ConsentChange as AuditConsentChange, NoAuditEvents, TransactionalAuditEvents,
};
use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlxTimestamp, ToSqlx};
use sqlx::{PgConnection, PgPool, Row, postgres::PgRow};

use super::{
    ConsentChange, ConsentDecision, ConsentError, ConsentRecord, ConsentSource, ConsentStore,
    PolicyVersion, Purpose,
};

/// Creates `consent_records` and the triggers that refuse `UPDATE` and `TRUNCATE`.
pub const CONSENT_MIGRATION_SQL: &str = include_str!("../../migrations/0003_consent.sql");

/// Second key of the per-account advisory lock that serializes consent writes.
const CONSENT_LOCK_SEED: i64 = 0x0063_6f6e_7365_6e74;

/// [`ConsentStore`] on `consent_records`. With an audit sink, every change also appends a
/// `consent_changed` entry in the same transaction.
#[derive(Clone, Debug)]
pub struct PostgresConsentStore<A = NoAuditEvents> {
    pool: PgPool,
    audit: A,
}

impl PostgresConsentStore {
    /// A store without audit entries.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self {
            pool,
            audit: NoAuditEvents,
        }
    }
}

impl<A> PostgresConsentStore<A> {
    /// Records every change through `audit` as well.
    #[must_use]
    pub fn with_audit_events<B>(self, audit: B) -> PostgresConsentStore<B> {
        PostgresConsentStore {
            pool: self.pool,
            audit,
        }
    }
}

fn store_error(error: impl std::error::Error + Send + Sync + 'static) -> ConsentError {
    ConsentError::Store(Box::new(error))
}

fn code(value: &str) -> Result<Code, ConsentError> {
    Code::new(value).map_err(store_error)
}

const fn audit_change(decision: ConsentDecision) -> AuditConsentChange {
    match decision {
        ConsentDecision::Granted => AuditConsentChange::Granted,
        ConsentDecision::Withdrawn => AuditConsentChange::Withdrawn,
    }
}

fn record(row: &PgRow) -> Result<ConsentRecord, ConsentError> {
    let text = |name: &str| row.try_get::<String, _>(name).map_err(store_error);
    let recorded_at: SqlxTimestamp = row.try_get("recorded_at").map_err(store_error)?;
    Ok(ConsentRecord {
        purpose: Purpose::new(&text("purpose")?)
            .map_err(|_| ConsentError::Corrupt("stored purpose is invalid"))?,
        decision: ConsentDecision::parse(&text("decision")?)?,
        policy_version: PolicyVersion::new(&text("policy_version")?)
            .map_err(|_| ConsentError::Corrupt("stored policy version is invalid"))?,
        source: ConsentSource::parse(&text("source")?)?,
        recorded_at: recorded_at.to_jiff(),
    })
}

impl<A: TransactionalAuditEvents> ConsentStore for PostgresConsentStore<A> {
    async fn record(
        &self,
        account: &str,
        changes: &[ConsentChange],
        at: Timestamp,
    ) -> Result<usize, ConsentError> {
        let mut transaction = self.pool.begin().await.map_err(store_error)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, $2))")
            .bind(account)
            .bind(CONSENT_LOCK_SEED)
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        let mut appended = 0;
        for change in changes {
            let inserted = sqlx::query(
                "INSERT INTO consent_records \
                 (account, purpose, decision, policy_version, source, recorded_at) \
                 SELECT $1, $2, $3, $4, $5, $6 \
                 WHERE (SELECT (latest.decision, latest.policy_version) \
                        FROM consent_records AS latest \
                        WHERE latest.account = $1 AND latest.purpose = $2 \
                        ORDER BY latest.id DESC LIMIT 1) \
                       IS DISTINCT FROM ($3::text, $4::text)",
            )
            .bind(account)
            .bind(change.purpose.as_str())
            .bind(change.decision.as_str())
            .bind(change.policy_version.as_str())
            .bind(change.source.as_str())
            .bind(at.to_sqlx())
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?
            .rows_affected();
            if inserted == 0 {
                continue;
            }
            appended += 1;
            let purpose = code(change.purpose.as_str())?;
            let policy_version = code(change.policy_version.as_str())?;
            let action = AuditAction::ConsentChanged {
                account,
                purpose: &purpose,
                policy_version: &policy_version,
                change: audit_change(change.decision),
            };
            self.audit
                .record_in(&mut transaction, action, at)
                .await
                .map_err(store_error)?;
        }
        transaction.commit().await.map_err(store_error)?;
        Ok(appended)
    }

    async fn history(&self, account: &str) -> Result<Vec<ConsentRecord>, ConsentError> {
        sqlx::query(
            "SELECT purpose, decision, policy_version, source, recorded_at \
             FROM consent_records WHERE account = $1 ORDER BY id",
        )
        .bind(account)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?
        .iter()
        .map(record)
        .collect()
    }
}

/// Deletes every consent record of `account`. Call it from the product's erasure transaction;
/// the audit chain keeps the pseudonymous `consent_changed` entries.
///
/// # Errors
///
/// The database error.
pub async fn erase_consents(
    connection: &mut PgConnection,
    account: &str,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query("DELETE FROM consent_records WHERE account = $1")
        .bind(account)
        .execute(connection)
        .await?;
    Ok(result.rows_affected())
}
