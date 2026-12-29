//! Every statement on the claims of the stores.

use std::time::Duration;

use jiff::Timestamp;
use jiff_sqlx::Timestamp as SqlxTimestamp;
use sqlx::PgPool;
use uuid::Uuid;

use super::AuditArchiveError;

/// How long the claims wait after the database moved. The original claims once a day, so its next claim comes
/// first and stops the copy.
pub(super) const MOVED_WAIT: Duration = Duration::from_secs(36 * 60 * 60);

/// Names the database, its cluster and the timeline of the cluster. A restore or a failover changes it.
macro_rules! origin {
    () => {
        "(SELECT system_identifier::text FROM pg_control_system()) || '/' \
         || left(pg_walfile_name(pg_current_wal_lsn()), 8) || '/' \
         || (SELECT oid::text FROM pg_database WHERE datname = current_database())"
    };
}

/// The state of the claims on one store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Binding {
    pub(super) owner: Uuid,
    /// The store has the object that names the owner.
    pub(super) bound: bool,
    pub(super) number: i64,
    pub(super) value: Option<Uuid>,
    pub(super) next_value: Option<Uuid>,
    /// Every claim up to this one is deleted.
    pub(super) forgotten_to: i64,
    /// `None` when no wait is left.
    pub(super) waits_until: Option<Timestamp>,
}

type BindingRow = (
    Uuid,
    bool,
    i64,
    Option<Uuid>,
    Option<Uuid>,
    i64,
    Option<SqlxTimestamp>,
);

#[derive(Clone, Debug)]
pub(super) struct OwnerTable {
    pool: PgPool,
}

impl OwnerTable {
    pub(super) const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Reads the row of the store, which it creates when it is missing. A database that moved since the last
    /// read starts its wait here.
    pub(super) async fn load(&self, store: &str) -> Result<Binding, AuditArchiveError> {
        sqlx::query(concat!(
            "INSERT INTO baukit_audit_archive_owners (store, owner, origin) VALUES ($1, $2, ",
            origin!(),
            ") ON CONFLICT (store) DO NOTHING"
        ))
        .bind(store)
        .bind(Uuid::new_v4())
        .execute(&self.pool)
        .await?;
        sqlx::query(concat!(
            "UPDATE baukit_audit_archive_owners SET origin = ",
            origin!(),
            ", waits_until = clock_timestamp() + make_interval(secs => $2) \
             WHERE store = $1 AND origin <> ",
            origin!()
        ))
        .bind(store)
        .bind(MOVED_WAIT.as_secs_f64())
        .execute(&self.pool)
        .await?;
        let (owner, bound, number, value, next_value, forgotten_to, waits_until): BindingRow =
            sqlx::query_as(
                "SELECT owner, bound, number, value, next_value, forgotten_to, \
                   CASE WHEN waits_until > clock_timestamp() THEN waits_until END \
                 FROM baukit_audit_archive_owners WHERE store = $1",
            )
            .bind(store)
            .fetch_one(&self.pool)
            .await?;
        Ok(Binding {
            owner,
            bound,
            number,
            value,
            next_value,
            forgotten_to,
            waits_until: waits_until.map(SqlxTimestamp::to_jiff),
        })
    }

    /// The owner ids of this database in its other stores.
    pub(super) async fn other_owners(&self, store: &str) -> Result<Vec<Uuid>, AuditArchiveError> {
        Ok(
            sqlx::query_scalar("SELECT owner FROM baukit_audit_archive_owners WHERE store <> $1")
                .bind(store)
                .fetch_all(&self.pool)
                .await?,
        )
    }

    pub(super) async fn bind(&self, store: &str) -> Result<(), AuditArchiveError> {
        sqlx::query("UPDATE baukit_audit_archive_owners SET bound = true WHERE store = $1")
            .bind(store)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Commits a new value for the claim behind `number`. `None` when another worker was first.
    pub(super) async fn propose(
        &self,
        store: &str,
        number: i64,
    ) -> Result<Option<Uuid>, AuditArchiveError> {
        let value = Uuid::new_v4();
        let proposed = sqlx::query(
            "UPDATE baukit_audit_archive_owners SET next_value = $3 \
             WHERE store = $1 AND number = $2 AND next_value IS NULL",
        )
        .bind(store)
        .bind(number)
        .bind(value)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok((proposed == 1).then_some(value))
    }

    /// Makes `value` the last claim. Returns `false` when another worker did.
    pub(super) async fn record(
        &self,
        store: &str,
        number: i64,
        value: Uuid,
    ) -> Result<bool, AuditArchiveError> {
        let recorded = sqlx::query(
            "UPDATE baukit_audit_archive_owners \
             SET number = number + 1, value = next_value, next_value = NULL \
             WHERE store = $1 AND number = $2 AND next_value = $3",
        )
        .bind(store)
        .bind(number)
        .bind(value)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(recorded == 1)
    }

    pub(super) async fn forgotten(
        &self,
        store: &str,
        number: i64,
    ) -> Result<(), AuditArchiveError> {
        sqlx::query(
            "UPDATE baukit_audit_archive_owners SET forgotten_to = greatest(forgotten_to, $2) \
             WHERE store = $1",
        )
        .bind(store)
        .bind(number)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
