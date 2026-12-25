pub(super) mod worker;

use crate::lent::warn_of;
use baukit_core::{
    clock::{Clock, SystemClock},
    maintenance::{PURGE_BATCH, PurgeBatch, Purges},
    savepoint::{BEGIN_LENT, take_back_transaction},
};
use jiff_sqlx::ToSqlx;
use std::sync::Arc;

use aws_lc_rs::hmac;
use baukit_audit::NoAuditEvents;
use baukit_jobs::{NewJob, PostgresJobStore};
use jiff::Timestamp;
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Row, postgres::PgRow};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::metrics::{Intake, record_intake, request_kind};
use super::{
    DataSubjectConfig, DataSubjectError, DataSubjectExportProduct, DataSubjectProduct,
    ERASURE_JOB_TYPE, EXPORT_JOB_TYPE, FINALIZATION_JOB_TYPE, MAX_PURGE_BATCH_SIZE, NoExport,
    config::SharedConfig,
};
use crate::{
    DiscoveryDocument, NormalizedRequest, OperationError, OperationKind, OperationResource,
    OperationStatus,
};

const EXECUTION_LOCK_NAMESPACE: &str = "baukit-data-subject:execution:";

/// PostgreSQL operation storage. Products apply the published migration first.
///
/// `D` and `X` are the deleter and export product of its [`DataSubjectConfig`].
pub struct PostgresDataSubjectStore<D, X = NoExport, A = NoAuditEvents, C = SystemClock> {
    pub(super) pool: PgPool,
    pub(super) config: SharedConfig<D, X, A, C>,
}

impl<D, X, A, C> Clone for PostgresDataSubjectStore<D, X, A, C> {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
            config: Arc::clone(&self.config),
        }
    }
}

impl<D, X, A, C: Clock> PostgresDataSubjectStore<D, X, A, C> {
    /// Validates all configuration before accepting work.
    /// The erasure service must use the same PostgreSQL database as this pool.
    ///
    /// # Errors
    ///
    /// [`DataSubjectError::Configuration`] when `config` fails validation.
    pub fn new(
        pool: PgPool,
        config: DataSubjectConfig<D, X, A, C>,
    ) -> Result<Self, DataSubjectError> {
        config.validate(config.erasure.clock().now())?;
        super::metrics::describe();
        Ok(Self {
            pool,
            config: Arc::new(config),
        })
    }

    /// Product pool used for operation and job transactions.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Public configuration, including exactly the operations this adapter implements.
    pub fn discovery(&self) -> DiscoveryDocument {
        self.config.discovery()
    }

    fn hash(&self, domain: &[u8], inputs: &[&[u8]]) -> Vec<u8> {
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.config.hash_key.expose().as_bytes());
        let mut context = hmac::Context::with_key(&key);
        context.update(domain);
        for input in inputs {
            context.update(&(input.len() as u64).to_be_bytes());
            context.update(input);
        }
        context.sign().as_ref().to_vec()
    }

    /// Resolves and queues one erasure atomically. Inputs remain transient.
    /// Callers must validate the idempotency key and authorize the client first.
    ///
    /// # Errors
    ///
    /// [`DataSubjectError::Conflict`] when the key was used with a different request,
    /// [`DataSubjectError::Database`] when PostgreSQL or the product's `resolve` fails,
    /// [`DataSubjectError::Jobs`] when the enqueue fails, [`DataSubjectError::Configuration`]
    /// when the operation retention overflows the clock, and [`DataSubjectError::Result`] for
    /// an unserializable request or an unreadable stored operation.
    pub async fn start_erasure(
        &self,
        client_id: &str,
        key: &str,
        request: &NormalizedRequest,
        product: &impl DataSubjectProduct,
    ) -> Result<OperationResource, DataSubjectError> {
        self.start(client_id, key, request, product, OperationKind::Erasure)
            .await
    }

    /// Resolves and queues one enabled export using its configured product port.
    /// Callers must validate the idempotency key and authorize the client first.
    ///
    /// # Errors
    ///
    /// [`DataSubjectError::Configuration`] when no export product is configured, otherwise
    /// the errors of [`Self::start_erasure`].
    pub async fn start_export(
        &self,
        client_id: &str,
        key: &str,
        request: &NormalizedRequest,
    ) -> Result<OperationResource, DataSubjectError>
    where
        X: DataSubjectExportProduct,
    {
        let product = self
            .config
            .export_product
            .as_ref()
            .ok_or(DataSubjectError::Configuration)?;
        self.start(
            client_id,
            key,
            request,
            product.as_ref(),
            OperationKind::Export,
        )
        .await
    }

    #[tracing::instrument(name = "data subject request", skip_all, fields(kind = request_kind(kind).as_str()), err(level = "debug"))]
    async fn start(
        &self,
        client_id: &str,
        key: &str,
        request: &NormalizedRequest,
        product: &impl DataSubjectProduct,
        kind: OperationKind,
    ) -> Result<OperationResource, DataSubjectError> {
        let intake = self
            .start_unobserved(client_id, key, request, product, kind)
            .await;
        record_intake(kind, intake)
    }

    async fn start_unobserved(
        &self,
        client_id: &str,
        key: &str,
        request: &NormalizedRequest,
        product: &impl DataSubjectProduct,
        kind: OperationKind,
    ) -> Result<Intake, DataSubjectError> {
        let (kind, job_type) = match kind {
            OperationKind::Erasure => ("erasure", ERASURE_JOB_TYPE),
            OperationKind::Export => ("export", EXPORT_JOB_TYPE),
        };
        let key_hash = self.hash(
            b"data-subject-key\0",
            &[client_id.as_bytes(), kind.as_bytes(), key.as_bytes()],
        );
        let normalized = Zeroizing::new(serde_json::to_vec(request)?);
        let request_hash = self.hash(b"data-subject-request\0", &[&normalized]);
        let mut transaction = self.pool.begin_with(BEGIN_LENT).await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(advisory_lock_key(&key_hash)?)
            .execute(&mut *transaction)
            .await?;
        let previous = sqlx::query("SELECT id, kind, status, subject_reference, created_at, completed_at, categories, restrictions, parts, receipt, error_code, request_hash FROM data_subject_operations WHERE client_id = $1 AND kind = $2 AND key_hash = $3")
            .bind(client_id).bind(kind).bind(&key_hash).fetch_optional(&mut *transaction).await?;
        if let Some(row) = previous {
            if row.try_get::<Vec<u8>, _>("request_hash")? != request_hash {
                return Err(DataSubjectError::Conflict);
            }
            return resource(&row).map(Intake::Replayed);
        }
        let mut subjects = product
            .resolve(&mut transaction, request.identifiers())
            .await?;
        take_back_transaction(&mut transaction)
            .await
            .inspect_err(warn_of("DataSubjectProduct::resolve"))?;
        subjects.sort_by(|left, right| {
            (&left.authentication_subject, &left.subject_id)
                .cmp(&(&right.authentication_subject, &right.subject_id))
        });
        subjects.dedup();
        let id = Uuid::now_v7();
        let now = self.config.erasure.clock().now();
        let row = sqlx::query("INSERT INTO data_subject_operations (id, kind, client_id, key_hash, request_hash, subject_reference, status, purge_after) VALUES ($1, $2, $3, $4, $5, $6, 'pending', $7) RETURNING id, kind, status, subject_reference, created_at, completed_at, categories, restrictions, parts, receipt, error_code")
            .bind(id).bind(kind).bind(client_id).bind(key_hash).bind(request_hash).bind(request.subject_reference())
            .bind((now.checked_add(self.config.operation_retention).map_err(|_| DataSubjectError::Configuration)?).to_sqlx())
            .fetch_one(&mut *transaction).await?;
        PostgresJobStore::new(self.pool.clone())
            .enqueue_in_transaction(
                &mut transaction,
                NewJob::new_at(
                    job_type,
                    serde_json::json!({"operationId": id, "subjects": subjects}),
                    self.config.max_attempts,
                    now,
                )
                .idempotency_key(id.to_string()),
            )
            .await?;
        let operation = resource(&row)?;
        transaction.commit().await?;
        Ok(Intake::Accepted(operation))
    }

    /// Client- and kind-isolated operation lookup. Foreign operations are absent.
    ///
    /// # Errors
    ///
    /// [`DataSubjectError::Database`] when the query fails and [`DataSubjectError::Result`]
    /// for a stored row that does not decode.
    pub async fn status(
        &self,
        client_id: &str,
        kind: OperationKind,
        id: Uuid,
    ) -> Result<Option<OperationResource>, DataSubjectError> {
        let kind = serde_json::to_value(kind)?;
        sqlx::query("SELECT id, kind, status, subject_reference, created_at, completed_at, categories, restrictions, parts, receipt, error_code FROM data_subject_operations WHERE id = $1 AND client_id = $2 AND kind = $3")
            .bind(id).bind(client_id).bind(kind.as_str().ok_or(DataSubjectError::Result)?)
            .fetch_optional(&self.pool).await?.map(|row| resource(&row)).transpose()
    }

    /// Returns exact bytes only for an owned, completed, unexpired export part.
    /// Expired metadata stays on the operation after its part bytes are purged.
    ///
    /// # Errors
    ///
    /// [`DataSubjectError::ExportNotReady`] before completion, [`DataSubjectError::ExportExpired`]
    /// after expiry, [`DataSubjectError::Database`] when the query fails, and
    /// [`DataSubjectError::Result`] for a stored row that does not decode.
    pub async fn export_part(
        &self,
        client_id: &str,
        id: Uuid,
        part_number: u32,
        now: Timestamp,
    ) -> Result<Option<Vec<u8>>, DataSubjectError> {
        let mut transaction = self.pool.begin().await?;
        let row = sqlx::query("SELECT id, kind, status, subject_reference, created_at, completed_at, categories, restrictions, parts, receipt, error_code, export_expires_at FROM data_subject_operations WHERE id = $1 AND client_id = $2 AND kind = 'export' FOR SHARE")
            .bind(id).bind(client_id).fetch_optional(&mut *transaction).await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let expires_at = row
            .try_get::<Option<jiff_sqlx::Timestamp>, _>("export_expires_at")?
            .map(jiff_sqlx::Timestamp::to_jiff);
        let operation = resource(&row)?;
        if operation.status == OperationStatus::Pending {
            return Err(DataSubjectError::ExportNotReady);
        }
        if !operation
            .parts
            .iter()
            .any(|part| part.part_number == part_number)
        {
            return Ok(None);
        }
        if operation.status != OperationStatus::Completed {
            return Ok(None);
        }
        if now >= expires_at.ok_or(DataSubjectError::Result)? {
            return Err(DataSubjectError::ExportExpired);
        }
        let bytes = sqlx::query_scalar("SELECT json_bytes FROM data_subject_export_parts WHERE operation_id = $1 AND part_number = $2 AND expires_at > $3")
            .bind(id).bind(i64::from(part_number)).bind(now.to_sqlx()).fetch_optional(&mut *transaction).await?;
        transaction.commit().await?;
        Ok(bytes)
    }

    /// Deletes at most `batch_size` expired parts and `batch_size` expired operations.
    /// A pending operation is never purged, so an unfinished erasure keeps its job.
    /// The returned count is operations removed; part expiry is independent.
    /// Schedule repeated calls using a product job and `baukit_jobs::FixedUtcInterval`.
    /// Zero or a size above [`MAX_PURGE_BATCH_SIZE`] is a configuration error.
    ///
    /// # Errors
    ///
    /// [`DataSubjectError::Configuration`] for an out-of-range `batch_size` and
    /// [`DataSubjectError::Database`] when a query or the commit fails.
    pub async fn purge_expired(
        &self,
        now: Timestamp,
        batch_size: u32,
    ) -> Result<u64, DataSubjectError> {
        if batch_size == 0 || batch_size > MAX_PURGE_BATCH_SIZE {
            return Err(DataSubjectError::Configuration);
        }
        let mut transaction = self.pool.begin().await?;
        let count = purge_operations(&mut transaction, now, batch_size).await?;
        purge_export_parts(&mut transaction, now, batch_size).await?;
        transaction.commit().await?;
        Ok(count)
    }
}

/// The purges of `data_subject_export_parts` and `data_subject_operations` for the maintenance
/// run. A pending operation is never purged, so an unfinished erasure keeps its row and its job.
#[must_use]
pub fn purges(pool: &PgPool) -> Purges {
    let parts = pool.clone();
    let operations = pool.clone();
    Purges::new()
        .with("data_subject_export_parts", move |now| {
            let pool = parts.clone();
            async move {
                let mut transaction = pool.begin().await?;
                let deleted = purge_export_parts(&mut transaction, now, PURGE_BATCH.get()).await?;
                transaction.commit().await?;
                Ok::<_, sqlx::Error>(PurgeBatch::of(deleted, PURGE_BATCH))
            }
        })
        .with("data_subject_operations", move |now| {
            let pool = operations.clone();
            async move {
                let mut transaction = pool.begin().await?;
                let deleted = purge_operations(&mut transaction, now, PURGE_BATCH.get()).await?;
                transaction.commit().await?;
                Ok::<_, sqlx::Error>(PurgeBatch::of(deleted, PURGE_BATCH))
            }
        })
}

/// Locks the operations before their jobs. An execution, and a call that ends a job, lock the job first,
/// but then only a pending operation. The purge leaves those out, so neither side waits for the other in a
/// circle.
async fn purge_operations(
    connection: &mut PgConnection,
    now: Timestamp,
    batch_size: u32,
) -> Result<u64, sqlx::Error> {
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM data_subject_operations WHERE purge_after < $1 AND status <> 'pending' ORDER BY purge_after, id LIMIT $2 FOR UPDATE SKIP LOCKED")
        .bind(now.to_sqlx()).bind(i64::from(batch_size)).fetch_all(&mut *connection).await?;
    let locked_jobs: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM job_outbox WHERE job_type = ANY($1) AND idempotency_key = ANY($2) ORDER BY id FOR UPDATE")
        .bind(vec![ERASURE_JOB_TYPE, EXPORT_JOB_TYPE, FINALIZATION_JOB_TYPE]).bind(ids.iter().map(ToString::to_string).collect::<Vec<_>>())
        .fetch_all(&mut *connection).await?;
    sqlx::query("DELETE FROM job_outbox WHERE id = ANY($1)")
        .bind(locked_jobs)
        .execute(&mut *connection)
        .await?;
    let deleted = sqlx::query(
        "DELETE FROM data_subject_operations WHERE id = ANY($1) AND purge_after < $2 AND status <> 'pending'",
    )
    .bind(ids)
    .bind(now.to_sqlx())
    .execute(connection)
    .await?
    .rows_affected();
    Ok(deleted)
}

async fn purge_export_parts(
    connection: &mut PgConnection,
    now: Timestamp,
    batch_size: u32,
) -> Result<u64, sqlx::Error> {
    let deleted = sqlx::query("WITH batch AS MATERIALIZED (SELECT operation_id, part_number FROM data_subject_export_parts WHERE expires_at <= $1 ORDER BY expires_at, operation_id, part_number LIMIT $2 FOR UPDATE SKIP LOCKED) DELETE FROM data_subject_export_parts WHERE (operation_id, part_number) IN (SELECT operation_id, part_number FROM batch)")
        .bind(now.to_sqlx()).bind(i64::from(batch_size)).execute(connection).await?.rows_affected();
    Ok(deleted)
}

/// Reads the operation once no other attempt works on it. The advisory lock lasts until the
/// transaction ends. The row stays unlocked, so a call that ends the job does not wait for the attempt.
pub(super) async fn load_for_execution(
    connection: &mut PgConnection,
    id: Uuid,
) -> Result<Option<OperationResource>, DataSubjectError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("{EXECUTION_LOCK_NAMESPACE}{id}"))
        .execute(&mut *connection)
        .await?;
    sqlx::query("SELECT id, kind, status, subject_reference, created_at, completed_at, categories, restrictions, parts, receipt, error_code FROM data_subject_operations WHERE id = $1")
        .bind(id).fetch_optional(connection).await?.map(|row| resource(&row)).transpose()
}

fn advisory_lock_key(hash: &[u8]) -> Result<i64, sqlx::Error> {
    hash.first_chunk::<8>()
        .map(|bytes| i64::from_be_bytes(*bytes))
        .ok_or_else(|| sqlx::Error::Protocol("advisory lock hash is shorter than 8 bytes".into()))
}

fn resource(row: &PgRow) -> Result<OperationResource, DataSubjectError> {
    let receipt: Option<Value> = row.try_get("receipt")?;
    let error_code: Option<String> = row.try_get("error_code")?;
    Ok(OperationResource {
        operation_id: row.try_get("id")?,
        kind: serde_json::from_value(Value::String(row.try_get("kind")?))?,
        status: serde_json::from_value(Value::String(row.try_get("status")?))?,
        subject_reference: row.try_get("subject_reference")?,
        created_at: row
            .try_get::<jiff_sqlx::Timestamp, _>("created_at")?
            .to_jiff(),
        completed_at: row
            .try_get::<Option<jiff_sqlx::Timestamp>, _>("completed_at")?
            .map(jiff_sqlx::Timestamp::to_jiff),
        categories: serde_json::from_value(row.try_get("categories")?)?,
        restrictions: serde_json::from_value(row.try_get("restrictions")?)?,
        parts: serde_json::from_value(row.try_get("parts")?)?,
        receipt: receipt.map(serde_json::from_value).transpose()?,
        error: error_code.map(|code| OperationError { code }),
    })
}
