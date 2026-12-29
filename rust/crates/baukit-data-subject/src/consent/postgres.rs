use std::collections::{BTreeMap, BTreeSet};

use crate::lent::warn_of;
use baukit_audit::{
    AuditAction, ChangedConsent, Code, ConsentChange as AuditConsentChange, NoAuditEvents,
    TransactionalAuditEvents,
};
use baukit_core::savepoint::{lend_transaction, require_lent_transaction};
use baukit_erasure::begin_fenced_write;
use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlxTimestamp, ToSqlx};
use sqlx::{PgConnection, PgPool, Row, postgres::PgRow};

use super::{
    ConsentChange, ConsentDecision, ConsentError, ConsentPolicy, ConsentRecord, ConsentSource,
    ConsentStore, PolicyVersion, Purpose,
};

/// Creates `consent_records` and the triggers that refuse `UPDATE` and `TRUNCATE`.
pub const CONSENT_MIGRATION_SQL: &str = include_str!("../../migrations/0003_consent.sql");

/// Second key of the per-account advisory lock that serializes consent writes.
const CONSENT_LOCK_SEED: i64 = 0x0063_6f6e_7365_6e74;

/// [`ConsentStore`] on `consent_records`. With an audit sink, every change also appends a
/// `consent_changed` entry in the same transaction.
///
/// `record` opens its transaction with [`begin_fenced_write`]. Inside
/// [`baukit_erasure::with_write_fence`] it answers [`ConsentError::Store`] with
/// [`baukit_erasure::ErasureError::ProfileErased`] for an erased profile, and it waits for every
/// other fenced write of that request. So record before or after a fenced write of your own, not
/// while one is open. Outside a scope it answers [`ConsentError::Store`] with
/// [`baukit_erasure::ErasureError::NoWriteFence`], so open one with
/// [`baukit_erasure::with_system_writes`] in a job, a seed or a test.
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

pub(super) fn store_error(error: impl std::error::Error + Send + Sync + 'static) -> ConsentError {
    ConsentError::Store(Box::new(error))
}

pub(super) fn code(value: &str) -> Result<Code, ConsentError> {
    Code::new(value).map_err(store_error)
}

/// Waits for the consent writes of `account` and holds back new ones until the transaction ends.
///
/// [`PostgresConsentStore::record`](ConsentStore::record) and
/// [`withdraw_and_erase_consents`](super::withdraw_and_erase_consents) take the same lock. Call it in a
/// transaction, before a read of the consents that later statements depend on. Outside a transaction
/// PostgreSQL releases the lock when the statement ends.
///
/// # Errors
///
/// [`ConsentError::Store`] when the statement fails.
pub async fn lock_consents(
    connection: &mut PgConnection,
    account: &str,
) -> Result<(), ConsentError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, $2))")
        .bind(account)
        .bind(CONSENT_LOCK_SEED)
        .execute(connection)
        .await
        .map_err(store_error)?;
    Ok(())
}

/// Takes the lock of [`lock_consents`] without waiting. Returns `false` when another transaction holds it.
///
/// Use it where a wait could deadlock, for example while the transaction already holds a row that a
/// consent write needs. On `false`, end the transaction and try again later.
///
/// # Errors
///
/// [`ConsentError::Store`] when the statement fails.
pub async fn try_lock_consents(
    connection: &mut PgConnection,
    account: &str,
) -> Result<bool, ConsentError> {
    sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, $2))")
        .bind(account)
        .bind(CONSENT_LOCK_SEED)
        .fetch_one(connection)
        .await
        .map_err(store_error)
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
        let mut transaction = begin_fenced_write(&self.pool).await.map_err(store_error)?;
        lock_consents(&mut transaction, account).await?;
        lend_transaction(&mut transaction)
            .await
            .map_err(store_error)?;
        let mut appended = 0;
        for change in changes {
            let inserted = sqlx::query_scalar::<_, Option<SqlxTimestamp>>(
                "INSERT INTO consent_records \
                 (account, purpose, decision, policy_version, source, recorded_at) \
                 SELECT $1, $2, $3, $4, $5, $6 \
                 WHERE (SELECT (latest.decision, latest.policy_version) \
                        FROM consent_records AS latest \
                        WHERE latest.account = $1 AND latest.purpose = $2 \
                        ORDER BY latest.id DESC LIMIT 1) \
                       IS DISTINCT FROM ($3::text, $4::text) \
                 RETURNING (SELECT latest.recorded_at FROM ( \
                     SELECT decision, recorded_at FROM consent_records \
                     WHERE account = $1 AND purpose = $2 ORDER BY id DESC LIMIT 1) AS latest \
                   WHERE $3::text = 'withdrawn' AND latest.decision = 'granted')",
            )
            .bind(account)
            .bind(change.purpose.as_str())
            .bind(change.decision.as_str())
            .bind(change.policy_version.as_str())
            .bind(change.source.as_str())
            .bind(at.to_sqlx())
            .fetch_optional(&mut *transaction)
            .await
            .map_err(store_error)?;
            let Some(given_at) = inserted else {
                continue;
            };
            appended += 1;
            let purpose = code(change.purpose.as_str())?;
            let policy_version = code(change.policy_version.as_str())?;
            let action = AuditAction::ConsentChanged(ChangedConsent {
                account,
                purpose: &purpose,
                policy_version: &policy_version,
                change: audit_change(change.decision),
                given_at: given_at.map(SqlxTimestamp::to_jiff),
            });
            self.audit
                .record_in(&mut transaction, action, at)
                .await
                .map_err(store_error)?;
            require_lent_transaction(&mut transaction)
                .await
                .inspect_err(warn_of("TransactionalAuditEvents::record_in"))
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

/// Whether `policy` lets the product process data of one person for `purpose`, read on the
/// caller's connection or transaction.
///
/// `accounts` lists every account name of that person. The latest decision among them counts. An
/// exempt purpose is always permitted, and without a decision nothing else is.
///
/// # Errors
///
/// [`ConsentError::Store`] for a database error and [`ConsentError::Corrupt`] for a row that does
/// not parse.
pub async fn consent_permits(
    connection: &mut PgConnection,
    policy: &ConsentPolicy,
    purpose: &Purpose,
    accounts: &[&str],
) -> Result<bool, ConsentError> {
    if policy.exempt().contains(purpose) {
        return Ok(true);
    }
    let accounts: Vec<((), &str)> = accounts.iter().map(|account| ((), *account)).collect();
    let permitted = consent_permitted_subjects(connection, policy, purpose, &accounts).await?;
    Ok(!permitted.is_empty())
}

/// [`consent_permits`] for many people in one query. `accounts` pairs the caller's key of a person
/// with one account name, and a person with several accounts has several pairs. Returns the keys
/// whose data may be processed.
///
/// # Errors
///
/// As [`consent_permits`].
pub async fn consent_permitted_subjects<K: Clone + Ord>(
    connection: &mut PgConnection,
    policy: &ConsentPolicy,
    purpose: &Purpose,
    accounts: &[(K, &str)],
) -> Result<BTreeSet<K>, ConsentError> {
    if policy.exempt().contains(purpose) {
        return Ok(accounts.iter().map(|(key, _)| key.clone()).collect());
    }
    let names: Vec<&str> = accounts.iter().map(|(_, account)| *account).collect();
    let rows = sqlx::query(
        "SELECT DISTINCT ON (account) \
         id, account, purpose, decision, policy_version, source, recorded_at \
         FROM consent_records WHERE account = ANY($1) AND purpose = $2 \
         ORDER BY account, id DESC",
    )
    .bind(names)
    .bind(purpose.as_str())
    .fetch_all(connection)
    .await
    .map_err(store_error)?;
    let mut latest = BTreeMap::new();
    for row in &rows {
        let account: String = row.try_get("account").map_err(store_error)?;
        let id: i64 = row.try_get("id").map_err(store_error)?;
        latest.insert(account, (id, record(row)?));
    }
    Ok(permitted_subjects(policy, purpose, accounts, &latest))
}

/// Keeps the newest decision of each person, by row id, and asks the policy about it.
fn permitted_subjects<K: Clone + Ord>(
    policy: &ConsentPolicy,
    purpose: &Purpose,
    accounts: &[(K, &str)],
    latest: &BTreeMap<String, (i64, ConsentRecord)>,
) -> BTreeSet<K> {
    let mut decisions: BTreeMap<&K, &(i64, ConsentRecord)> = BTreeMap::new();
    for (key, account) in accounts {
        let Some(candidate) = latest.get(*account) else {
            continue;
        };
        decisions
            .entry(key)
            .and_modify(|newest| {
                if candidate.0 > newest.0 {
                    *newest = candidate;
                }
            })
            .or_insert(candidate);
    }
    decisions
        .into_iter()
        .filter(|(_, (_, record))| policy.permits(std::slice::from_ref(record), purpose))
        .map(|(key, _)| key.clone())
        .collect()
}

/// Reads the purpose, the policy version and the time of each consent of `account` that is active.
pub(super) async fn active_consents(
    connection: &mut PgConnection,
    account: &str,
) -> Result<Vec<(String, String, Timestamp)>, ConsentError> {
    let rows: Vec<(String, String, SqlxTimestamp)> = sqlx::query_as(
        "SELECT purpose, policy_version, recorded_at FROM ( \
           SELECT DISTINCT ON (purpose) purpose, policy_version, recorded_at, decision \
           FROM consent_records WHERE account = $1 ORDER BY purpose, id DESC) AS latest \
         WHERE decision = 'granted' ORDER BY purpose",
    )
    .bind(account)
    .fetch_all(connection)
    .await
    .map_err(store_error)?;
    Ok(rows
        .into_iter()
        .map(|(purpose, policy_version, given_at)| (purpose, policy_version, given_at.to_jiff()))
        .collect())
}

/// Deletes every consent record of `account`. The audit chain keeps the pseudonymous `consent_changed`
/// entries.
///
/// A product with an audit log calls [`super::withdraw_and_erase_consents`] in its erasure transaction
/// instead, which also records the end of each consent.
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

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), ConsentError>;

    fn decided(
        id: i64,
        decision: ConsentDecision,
        version: &str,
    ) -> Result<(i64, ConsentRecord), ConsentError> {
        Ok((
            id,
            ConsentRecord {
                purpose: Purpose::new("health")?,
                decision,
                policy_version: PolicyVersion::new(version)?,
                source: ConsentSource::User,
                recorded_at: Timestamp::UNIX_EPOCH,
            },
        ))
    }

    #[test]
    fn the_newest_decision_among_a_persons_accounts_counts() -> TestResult {
        let health = Purpose::new("health")?;
        let policy = ConsentPolicy::new(
            PolicyVersion::new("2")?,
            BTreeSet::from([health.clone()]),
            BTreeSet::new(),
            BTreeSet::new(),
        )?;
        let latest = BTreeMap::from([
            (
                "old-grant".to_owned(),
                decided(1, ConsentDecision::Granted, "2")?,
            ),
            (
                "withdrawn".to_owned(),
                decided(2, ConsentDecision::Withdrawn, "2")?,
            ),
            (
                "new-grant".to_owned(),
                decided(3, ConsentDecision::Granted, "2")?,
            ),
            (
                "stale".to_owned(),
                decided(4, ConsentDecision::Granted, "1")?,
            ),
        ]);
        let accounts = [
            (1, "old-grant"),
            (1, "withdrawn"),
            (2, "new-grant"),
            (2, "withdrawn"),
            (3, "stale"),
            (4, "undecided"),
        ];
        assert_eq!(
            permitted_subjects(&policy, &health, &accounts, &latest),
            BTreeSet::from([2])
        );
        Ok(())
    }
}
