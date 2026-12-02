use jiff_sqlx::ToSqlx;
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

use baukit_audit::{AuditAction, NoAuditEvents, TransactionalAuditEvents};
use baukit_erasure::{ErasureState, IdentityAccountDeleter};
use baukit_jobs::{ClaimedJob, JobCancellation, JobError, JobHandler, NewJob, PostgresJobStore};
use jiff::{RoundMode, SignedDuration, Timestamp, TimestampRound, Unit};
use serde::Deserialize;
use sqlx::{Acquire, PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{
    DataSubjectError, DataSubjectExportProduct, DataSubjectProduct, ERASURE_JOB_TYPE,
    EXPORT_JOB_TYPE, FINALIZATION_JOB_TYPE, LocalSubject, NoExport, PostgresDataSubjectStore,
    store::load_for_execution,
};
use crate::{
    CONTRACT_VERSION, OperationKind, OperationResource, OperationStatus, RECEIPT_TYPE,
    ReceiptPayload, codes,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExecutionPayload {
    operation_id: Uuid,
    subjects: Vec<LocalSubject>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinalizationPayload {
    operation_id: Uuid,
    #[serde(default)]
    check_count: u32,
}

/// Lease-aware erasure, export and identity-completion worker.
/// Register with the product's `baukit_jobs::WorkerRunner`.
///
/// `P` is the product adapter, `D` and `X` the deleter and export product of the store.
pub struct DataSubjectHandler<P, D, X = NoExport, A = NoAuditEvents> {
    store: PostgresDataSubjectStore<D, X, A>,
    product: Arc<P>,
}

impl<P, D, X, A> Clone for DataSubjectHandler<P, D, X, A> {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            product: Arc::clone(&self.product),
        }
    }
}

impl<P, D, X, A> DataSubjectHandler<P, D, X, A>
where
    P: DataSubjectProduct,
    D: IdentityAccountDeleter,
    X: DataSubjectExportProduct,
    A: TransactionalAuditEvents + 'static,
{
    /// Uses the same store and product adapter as the authenticated router.
    pub fn new(store: PostgresDataSubjectStore<D, X, A>, product: Arc<P>) -> Self {
        Self { store, product }
    }

    async fn execute(
        &self,
        job: &ClaimedJob,
        cancellation: &JobCancellation,
        id: Uuid,
        subjects: Option<Vec<LocalSubject>>,
        check_count: u32,
    ) -> Result<(), DataSubjectError> {
        let jobs = PostgresJobStore::new(self.store.pool.clone());
        let mut transaction = self.store.pool.begin().await?;
        if !jobs
            .check_lease_held_in_transaction(
                &mut transaction,
                cancellation.lease(),
                Timestamp::now(),
            )
            .await?
        {
            return Err(DataSubjectError::Jobs);
        }
        let identity_deadline = self
            .advance_operation(&mut transaction, job, id, subjects)
            .await?;
        if !jobs
            .complete_lease_in_transaction(&mut transaction, cancellation.lease(), Timestamp::now())
            .await?
        {
            return Err(DataSubjectError::Jobs);
        }
        sqlx::query("DELETE FROM job_outbox WHERE id = $1")
            .bind(job.id)
            .execute(&mut *transaction)
            .await?;
        if let Some(deadline) = identity_deadline {
            self.schedule_finalization(&jobs, &mut transaction, id, check_count, deadline)
                .await?;
        }
        transaction.commit().await?;
        cancellation.mark_completed_in_transaction();
        Ok(())
    }

    /// Returns the identity-deletion deadline when the operation must be checked again.
    async fn advance_operation(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        job: &ClaimedJob,
        id: Uuid,
        subjects: Option<Vec<LocalSubject>>,
    ) -> Result<Option<Timestamp>, DataSubjectError> {
        let Some(operation) = load_for_execution(transaction, id).await? else {
            return Ok(None);
        };
        if operation.status != OperationStatus::Pending {
            return Ok(None);
        }
        if operation.kind == OperationKind::Export {
            if job.job_type != EXPORT_JOB_TYPE {
                return Err(DataSubjectError::Result);
            }
            self.export_result(
                transaction,
                operation,
                subjects.ok_or(DataSubjectError::Result)?,
            )
            .await?;
            return Ok(None);
        }
        match subjects {
            Some(subjects) => {
                self.erase_subjects(transaction, id, operation, &subjects)
                    .await
            }
            None => {
                self.finish_identity_deletion(transaction, id, operation)
                    .await
            }
        }
    }

    async fn erase_subjects(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
        mut operation: OperationResource,
        subjects: &[LocalSubject],
    ) -> Result<Option<Timestamp>, DataSubjectError> {
        let mut fenced = HashSet::new();
        let mut waiting = false;
        for subject in subjects {
            if let Some(authentication_subject) = &subject.authentication_subject
                && fenced.insert(authentication_subject)
            {
                waiting |= self
                    .fence_identity(transaction, id, authentication_subject)
                    .await?;
            }
            let report = self.product.erase(transaction, subject).await?;
            operation.categories.extend(report.categories);
            operation.restrictions.extend(report.restrictions);
        }
        if waiting {
            let started_at: jiff_sqlx::Timestamp = sqlx::query_scalar("UPDATE data_subject_operations SET categories = $2, restrictions = $3, identity_deletion_started_at = clock_timestamp() WHERE id = $1 RETURNING identity_deletion_started_at")
                .bind(id).bind(serde_json::to_value(operation.categories)?)
                .bind(serde_json::to_value(operation.restrictions)?)
                .fetch_one(&mut **transaction).await?;
            return Ok(Some(
                started_at.to_jiff() + self.store.config.identity_deletion_timeout,
            ));
        }
        operation.status = result_status(subjects.is_empty(), &operation);
        self.sign_result(transaction, operation).await?;
        Ok(None)
    }

    /// Fences one authentication subject and returns whether its identity deletion is still pending.
    async fn fence_identity(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
        authentication_subject: &str,
    ) -> Result<bool, DataSubjectError> {
        let identity = self
            .store
            .config
            .erasure
            .fence_as_operator_in_transaction(transaction, authentication_subject)
            .await
            .map_err(|_| DataSubjectError::Database)?;
        if identity.status != ErasureState::Pending {
            return Ok(false);
        }
        sqlx::query("INSERT INTO data_subject_identity_operations (operation_id, identity_operation_id) VALUES ($1, $2)")
            .bind(id).bind(identity.operation_id).execute(&mut **transaction).await?;
        Ok(true)
    }

    async fn finish_identity_deletion(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
        mut operation: OperationResource,
    ) -> Result<Option<Timestamp>, DataSubjectError> {
        let started_at: Option<jiff_sqlx::Timestamp> = sqlx::query_scalar(
            "SELECT identity_deletion_started_at FROM data_subject_operations WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&mut **transaction)
        .await?;
        let deadline = started_at.ok_or(DataSubjectError::Result)?.to_jiff()
            + self.store.config.identity_deletion_timeout;
        let states: Vec<String> = sqlx::query_scalar("SELECT identity_operation.state FROM erasure_operations AS identity_operation JOIN data_subject_identity_operations AS dependency ON dependency.identity_operation_id = identity_operation.id WHERE dependency.operation_id = $1")
            .bind(id).fetch_all(&mut **transaction).await?;
        if states.is_empty() {
            return Err(DataSubjectError::Result);
        }
        if states.iter().any(|state| state == "failed") || Timestamp::now() >= deadline {
            sqlx::query("UPDATE data_subject_operations SET status = 'failed', completed_at = now(), error_code = $2 WHERE id = $1")
                .bind(id).bind(codes::OPERATION_FAILED).execute(&mut **transaction).await?;
            return Ok(None);
        }
        if states.iter().any(|state| state != "completed") {
            return Ok(Some(deadline));
        }
        operation.status = result_status(false, &operation);
        self.sign_result(transaction, operation).await?;
        Ok(None)
    }

    async fn schedule_finalization(
        &self,
        jobs: &PostgresJobStore,
        transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
        check_count: u32,
        deadline: Timestamp,
    ) -> Result<(), DataSubjectError> {
        let delay = SignedDuration::from_secs((1_i64 << check_count.min(6)).min(60));
        let run_after = (Timestamp::now() + delay).min(deadline);
        jobs.enqueue_in_transaction(
            transaction,
            NewJob::new(
                FINALIZATION_JOB_TYPE,
                serde_json::json!({"operationId": id, "checkCount": check_count}),
                self.store.config.max_attempts,
            )
            .idempotency_key(id.to_string())
            .run_after(run_after),
        )
        .await?;
        Ok(())
    }

    async fn export_result(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        mut operation: OperationResource,
        subjects: Vec<LocalSubject>,
    ) -> Result<(), DataSubjectError> {
        let product = self
            .store
            .config
            .export_product
            .as_ref()
            .ok_or(DataSubjectError::Configuration)?;
        let mut execution = transaction.begin().await?;
        let mut categories = BTreeMap::new();
        for subject in &subjects {
            for category in product.export(&mut execution, subject).await? {
                categories
                    .entry(category.name)
                    .or_insert_with(Vec::new)
                    .extend(category.records);
            }
        }
        let split =
            super::export::split(categories, self.store.config.limits.max_export_part_bytes);
        let (categories, parts) = match split {
            Ok(result) => result,
            Err(DataSubjectError::ExportRecordTooLarge) => {
                execution.rollback().await?;
                sqlx::query("UPDATE data_subject_operations SET status = 'failed', completed_at = now(), error_code = $2 WHERE id = $1")
                    .bind(operation.operation_id).bind(codes::EXPORT_RECORD_TOO_LARGE)
                    .execute(&mut **transaction).await?;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        operation.categories = categories;
        operation.status = result_status(subjects.is_empty(), &operation);
        operation.parts = parts.iter().map(|part| part.metadata.clone()).collect();
        let completed_at = now_in_micros()?;
        operation.completed_at = Some(completed_at);
        let expires_at = completed_at
            .checked_add(self.store.config.export_retention)
            .map_err(|_| DataSubjectError::Configuration)?;
        for part in parts {
            sqlx::query("INSERT INTO data_subject_export_parts (operation_id, part_number, json_bytes, sha256, bytes, expires_at) VALUES ($1, $2, $3, $4, $5, $6)")
                .bind(operation.operation_id).bind(i64::from(part.metadata.part_number))
                .bind(part.bytes).bind(part.metadata.sha256).bind(i64::try_from(part.metadata.bytes).map_err(|_| DataSubjectError::Result)?).bind(expires_at.to_sqlx())
                .execute(&mut *execution).await?;
        }
        let exported_at = completed_at;
        let operation_id = operation.operation_id;
        self.sign_result(&mut execution, operation).await?;
        self.record_exports(&mut execution, &subjects, operation_id, exported_at)
            .await?;
        execution.commit().await?;
        Ok(())
    }

    /// One `data_exported` entry per exported subject, named by its authentication subject when it
    /// has one, so the erasure of that account unlinks the entry too.
    async fn record_exports(
        &self,
        connection: &mut sqlx::PgConnection,
        subjects: &[LocalSubject],
        operation_id: Uuid,
        at: Timestamp,
    ) -> Result<(), DataSubjectError> {
        let audit = self.store.config.erasure.audit_events();
        for subject in subjects {
            let account = subject
                .authentication_subject
                .as_deref()
                .unwrap_or(&subject.subject_id);
            let action = AuditAction::DataExported {
                account,
                request_id: operation_id,
            };
            audit
                .record_in(connection, action, at)
                .await
                .map_err(|_| DataSubjectError::Database)?;
        }
        Ok(())
    }

    async fn sign_result(
        &self,
        connection: &mut PgConnection,
        operation: OperationResource,
    ) -> Result<(), DataSubjectError> {
        let completed_at = match operation.completed_at {
            Some(completed_at) => completed_at,
            None => now_in_micros()?,
        };
        let receipt = self
            .store
            .config
            .signer
            .sign(&ReceiptPayload {
                receipt_type: RECEIPT_TYPE.into(),
                contract_version: CONTRACT_VERSION.into(),
                operation_id: operation.operation_id,
                kind: operation.kind,
                status: operation.status,
                subject_reference: operation.subject_reference,
                service: self.store.config.service.clone(),
                created_at: operation.created_at,
                completed_at,
                categories: operation.categories.clone(),
                restrictions: operation.restrictions.clone(),
                parts: operation.parts.clone(),
            })
            .map_err(|_| DataSubjectError::Result)?;
        sqlx::query("UPDATE data_subject_operations SET status = $2, completed_at = $3, categories = $4, restrictions = $5, receipt = $6, parts = $7, export_expires_at = $8 WHERE id = $1")
            .bind(operation.operation_id).bind(serde_json::to_value(operation.status)?.as_str().ok_or(DataSubjectError::Result)?)
            .bind(completed_at.to_sqlx()).bind(serde_json::to_value(operation.categories)?)
            .bind(serde_json::to_value(operation.restrictions)?).bind(serde_json::to_value(receipt)?)
            .bind(serde_json::to_value(operation.parts)?)
            .bind((if operation.kind == OperationKind::Export && operation.status == OperationStatus::Completed {
                Some(completed_at.checked_add(self.store.config.export_retention).map_err(|_| DataSubjectError::Configuration)?)
            } else { None }).map(ToSqlx::to_sqlx))
            .execute(connection).await?;
        Ok(())
    }
}

/// The current time at PostgreSQL's microsecond precision, so signed receipts match stored rows.
fn now_in_micros() -> Result<Timestamp, DataSubjectError> {
    Timestamp::now()
        .round(
            TimestampRound::new()
                .smallest(Unit::Microsecond)
                .mode(RoundMode::Trunc),
        )
        .map_err(|_| DataSubjectError::Result)
}

fn result_status(not_found: bool, operation: &OperationResource) -> OperationStatus {
    if not_found {
        OperationStatus::NotFound
    } else if operation.restrictions.is_empty() {
        OperationStatus::Completed
    } else {
        OperationStatus::Restricted
    }
}

impl<P, D, X, A> JobHandler for DataSubjectHandler<P, D, X, A>
where
    P: DataSubjectProduct,
    D: IdentityAccountDeleter,
    X: DataSubjectExportProduct,
    A: TransactionalAuditEvents + 'static,
{
    fn job_types(&self) -> &'static [&'static str] {
        &[ERASURE_JOB_TYPE, EXPORT_JOB_TYPE, FINALIZATION_JOB_TYPE]
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        let (id, subjects, check_count) = match job.job_type.as_str() {
            ERASURE_JOB_TYPE | EXPORT_JOB_TYPE => {
                let payload: ExecutionPayload = serde_json::from_value(job.payload.clone())
                    .map_err(|_| JobError::permanent("invalid data subject execution payload"))?;
                (payload.operation_id, Some(payload.subjects), 0)
            }
            FINALIZATION_JOB_TYPE => {
                let payload: FinalizationPayload = serde_json::from_value(job.payload.clone())
                    .map_err(|_| {
                        JobError::permanent("invalid data subject finalization payload")
                    })?;
                (
                    payload.operation_id,
                    None,
                    payload.check_count.saturating_add(1),
                )
            }
            _ => return Err(JobError::permanent("invalid data subject job kind")),
        };
        self.execute(job, &cancellation, id, subjects, check_count)
            .await
            .map_err(|_| JobError::retryable("data subject execution unavailable"))
    }
}
