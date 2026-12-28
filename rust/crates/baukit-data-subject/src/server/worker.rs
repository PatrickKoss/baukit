use crate::lent::warn_of;
use baukit_core::{
    clock::{Clock, SystemClock},
    error_text::error_without_values,
    savepoint::{BEGIN_LENT, Savepoint, lend_transaction, require_lent_transaction},
};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

use baukit_audit::{AuditAction, NoAuditEvents, TransactionalAuditEvents};
use baukit_erasure::{ErasureState, IdentityAccountDeleter};
use baukit_jobs::{ClaimedJob, JobCancellation, JobError, JobHandler, NewJob, PostgresJobStore};
use jiff::{RoundMode, SignedDuration, Timestamp, TimestampRound, Unit};
use serde::Deserialize;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{
    DataSubjectError, DataSubjectExportProduct, DataSubjectProduct, ERASURE_JOB_TYPE,
    EXPORT_JOB_TYPE, FINALIZATION_JOB_TYPE, LocalSubject, NoExport, PostgresDataSubjectStore,
    store::{load_for_execution, worker as store_worker},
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

/// What an attempt writes to its operation once it has completed its job.
enum Outcome {
    /// The operation had ended before the attempt.
    Unchanged,
    /// Somebody still deletes the identities of the operation, until the deadline.
    Waiting(Timestamp),
    IdentityDeletion {
        started: store_worker::IdentityDeletion,
        identity_operations: Vec<Uuid>,
    },
    Failed(&'static str),
    Finished(store_worker::ResultRow),
}

/// Lease-aware erasure, export and identity-completion worker.
/// Register with the product's `baukit_jobs::WorkerRunner`.
///
/// `P` is the product adapter, `D` and `X` the deleter and export product of the store.
pub struct DataSubjectHandler<P, D, X = NoExport, A = NoAuditEvents, C = SystemClock> {
    store: PostgresDataSubjectStore<D, X, A, C>,
    product: Arc<P>,
}

impl<P, D, X, A, C> Clone for DataSubjectHandler<P, D, X, A, C> {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            product: Arc::clone(&self.product),
        }
    }
}

impl<P, D, X, A, C> DataSubjectHandler<P, D, X, A, C>
where
    P: DataSubjectProduct,
    D: IdentityAccountDeleter,
    X: DataSubjectExportProduct,
    A: TransactionalAuditEvents + 'static,
    C: Clock,
{
    /// Uses the same store and product adapter as the authenticated router.
    pub fn new(store: PostgresDataSubjectStore<D, X, A, C>, product: Arc<P>) -> Self {
        Self { store, product }
    }

    /// Completes the job before it writes to the operation. A failure or cancellation of the job locks
    /// the two rows in that order too, because a trigger on the job ends the operation.
    async fn execute(
        &self,
        job: &ClaimedJob,
        cancellation: &JobCancellation,
        id: Uuid,
        subjects: Option<Vec<LocalSubject>>,
        check_count: u32,
    ) -> Result<(), DataSubjectError> {
        let jobs = PostgresJobStore::new(self.store.pool.clone());
        let mut transaction = self.store.pool.begin_with(BEGIN_LENT).await?;
        if !jobs
            .check_lease_held_without_lock(
                &mut transaction,
                cancellation.lease(),
                self.store.config.erasure.clock().now(),
            )
            .await?
        {
            return Err(DataSubjectError::Jobs);
        }
        let outcome = self
            .advance_operation(&mut transaction, job, id, subjects)
            .await?;
        if !jobs
            .complete_lease_in_transaction(
                &mut transaction,
                cancellation.lease(),
                self.store.config.erasure.clock().now(),
            )
            .await?
        {
            return Err(DataSubjectError::Jobs);
        }
        store_worker::delete_job(&mut transaction, job.id).await?;
        if let Some(deadline) = self.write_outcome(&mut transaction, id, outcome).await? {
            self.schedule_finalization(&jobs, &mut transaction, id, check_count, deadline)
                .await?;
        }
        transaction.commit().await?;
        cancellation.mark_completed_in_transaction();
        Ok(())
    }

    /// Returns the identity-deletion deadline when the operation must be checked again.
    async fn write_outcome(
        &self,
        connection: &mut PgConnection,
        id: Uuid,
        outcome: Outcome,
    ) -> Result<Option<Timestamp>, DataSubjectError> {
        match outcome {
            Outcome::Unchanged => Ok(None),
            Outcome::Waiting(deadline) => Ok(Some(deadline)),
            Outcome::IdentityDeletion {
                started,
                identity_operations,
            } => {
                for identity_operation in identity_operations {
                    store_worker::link_identity_operation(connection, id, identity_operation)
                        .await?;
                }
                let started_at =
                    store_worker::start_identity_deletion(connection, id, started).await?;
                Ok(Some(
                    started_at + self.store.config.identity_deletion_timeout,
                ))
            }
            Outcome::Failed(code) => {
                store_worker::fail_operation(connection, id, code).await?;
                Ok(None)
            }
            Outcome::Finished(row) => {
                store_worker::write_result(connection, row).await?;
                Ok(None)
            }
        }
    }

    /// Does the work of the operation, without a lock on its row.
    async fn advance_operation(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        job: &ClaimedJob,
        id: Uuid,
        subjects: Option<Vec<LocalSubject>>,
    ) -> Result<Outcome, DataSubjectError> {
        let Some(operation) = load_for_execution(transaction, id).await? else {
            return Ok(Outcome::Unchanged);
        };
        if operation.status != OperationStatus::Pending {
            return Ok(Outcome::Unchanged);
        }
        if operation.kind == OperationKind::Export {
            if job.job_type != EXPORT_JOB_TYPE {
                return Err(DataSubjectError::Result);
            }
            return self
                .export_result(
                    transaction,
                    operation,
                    subjects.ok_or(DataSubjectError::Result)?,
                )
                .await;
        }
        match subjects {
            Some(subjects) => self.erase_subjects(transaction, operation, &subjects).await,
            None => {
                self.finish_identity_deletion(transaction, id, operation)
                    .await
            }
        }
    }

    async fn erase_subjects(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        mut operation: OperationResource,
        subjects: &[LocalSubject],
    ) -> Result<Outcome, DataSubjectError> {
        let authentication_subjects: Vec<&str> = subjects
            .iter()
            .filter_map(|subject| subject.authentication_subject.as_deref())
            .collect();
        self.store
            .config
            .erasure
            .store()
            .lock_subjects(transaction, &authentication_subjects)
            .await
            .map_err(|error| storage_failed(&error))?;
        let mut fenced = HashSet::new();
        let mut identity_operations = Vec::new();
        for subject in subjects {
            if let Some(authentication_subject) = &subject.authentication_subject
                && fenced.insert(authentication_subject)
            {
                identity_operations.extend(
                    self.fence_identity(transaction, authentication_subject)
                        .await?,
                );
            }
            let report = self.product.erase(transaction, subject).await?;
            require_lent_transaction(transaction)
                .await
                .inspect_err(warn_of("DataSubjectProduct::erase"))?;
            operation.categories.extend(report.categories);
            operation.restrictions.extend(report.restrictions);
        }
        if !identity_operations.is_empty() {
            return Ok(Outcome::IdentityDeletion {
                started: store_worker::IdentityDeletion {
                    categories: serde_json::to_value(operation.categories)?,
                    restrictions: serde_json::to_value(operation.restrictions)?,
                    started_at: self.store.config.erasure.clock().now(),
                },
                identity_operations,
            });
        }
        operation.status = result_status(subjects.is_empty(), &operation);
        self.sign_result(operation).map(Outcome::Finished)
    }

    /// Fences one authentication subject and returns its identity deletion while that is pending.
    async fn fence_identity(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        authentication_subject: &str,
    ) -> Result<Option<Uuid>, DataSubjectError> {
        let identity = self
            .store
            .config
            .erasure
            .fence_as_operator_in_transaction(transaction, authentication_subject)
            .await
            .map_err(|error| storage_failed(&error))?;
        Ok((identity.status == ErasureState::Pending).then_some(identity.operation_id))
    }

    async fn finish_identity_deletion(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        id: Uuid,
        mut operation: OperationResource,
    ) -> Result<Outcome, DataSubjectError> {
        let started_at = store_worker::identity_deletion_started_at(transaction, id).await?;
        let deadline = started_at.ok_or(DataSubjectError::Result)?
            + self.store.config.identity_deletion_timeout;
        let states = store_worker::identity_operation_states(transaction, id).await?;
        if states.is_empty() {
            return Err(DataSubjectError::Result);
        }
        if states.iter().any(|state| state == "failed")
            || self.store.config.erasure.clock().now() >= deadline
        {
            return Ok(Outcome::Failed(codes::OPERATION_FAILED));
        }
        if states.iter().any(|state| state != "completed") {
            return Ok(Outcome::Waiting(deadline));
        }
        operation.status = result_status(false, &operation);
        self.sign_result(operation).map(Outcome::Finished)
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
        let run_after = (self.store.config.erasure.clock().now() + delay).min(deadline);
        jobs.enqueue_in_transaction(
            transaction,
            NewJob::new_at(
                FINALIZATION_JOB_TYPE,
                serde_json::json!({"operationId": id, "checkCount": check_count}),
                self.store.config.max_attempts,
                self.store.config.erasure.clock().now(),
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
        operation: OperationResource,
        subjects: Vec<LocalSubject>,
    ) -> Result<Outcome, DataSubjectError> {
        let product = self
            .store
            .config
            .export_product
            .as_ref()
            .ok_or(DataSubjectError::Configuration)?;
        let mut savepoint = Savepoint::open(transaction).await?;
        let written = self
            .write_export(
                savepoint.connection(),
                product.as_ref(),
                operation,
                &subjects,
            )
            .await;
        match savepoint.close(written, DataSubjectError::from).await {
            Err(DataSubjectError::ExportRecordTooLarge) => {
                Ok(Outcome::Failed(codes::EXPORT_RECORD_TOO_LARGE))
            }
            written => written.map(Outcome::Finished),
        }
    }

    async fn write_export(
        &self,
        connection: &mut PgConnection,
        product: &X,
        mut operation: OperationResource,
        subjects: &[LocalSubject],
    ) -> Result<store_worker::ResultRow, DataSubjectError> {
        lend_transaction(connection).await?;
        let mut categories = BTreeMap::new();
        for subject in subjects {
            let exported = product.export(connection, subject).await?;
            require_lent_transaction(connection)
                .await
                .inspect_err(warn_of("DataSubjectExportProduct::export"))?;
            for category in exported {
                categories
                    .entry(category.name)
                    .or_insert_with(Vec::new)
                    .extend(category.records);
            }
        }
        let (categories, parts) =
            super::export::split(categories, self.store.config.limits.max_export_part_bytes)?;
        operation.categories = categories;
        operation.status = result_status(subjects.is_empty(), &operation);
        operation.parts = parts.iter().map(|part| part.metadata.clone()).collect();
        let completed_at = self.completion_time(&operation)?;
        operation.completed_at = Some(completed_at);
        let expires_at = completed_at
            .checked_add(self.store.config.export_retention)
            .map_err(|_| DataSubjectError::Configuration)?;
        for part in parts {
            let row = store_worker::ExportPartRow {
                operation_id: operation.operation_id,
                part_number: i64::from(part.metadata.part_number),
                json_bytes: part.bytes,
                sha256: &part.metadata.sha256,
                bytes: i64::try_from(part.metadata.bytes).map_err(|_| DataSubjectError::Result)?,
                expires_at,
            };
            store_worker::insert_export_part(connection, row).await?;
        }
        let operation_id = operation.operation_id;
        let row = self.sign_result(operation)?;
        self.record_exports(connection, subjects, operation_id, completed_at)
            .await?;
        Ok(row)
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
                .map_err(|error| storage_failed(&error))?;
            require_lent_transaction(connection)
                .await
                .inspect_err(warn_of("TransactionalAuditEvents::record_in"))?;
        }
        Ok(())
    }

    /// PostgreSQL's clock wrote `created_at`. A worker whose clock is behind it ends the operation at
    /// that time, because a receipt never ends before it starts.
    fn completion_time(
        &self,
        operation: &OperationResource,
    ) -> Result<Timestamp, DataSubjectError> {
        let now = now_in_micros(self.store.config.erasure.clock().now())?;
        Ok(now.max(operation.created_at))
    }

    fn sign_result(
        &self,
        operation: OperationResource,
    ) -> Result<store_worker::ResultRow, DataSubjectError> {
        let completed_at = match operation.completed_at {
            Some(completed_at) => completed_at,
            None => self.completion_time(&operation)?,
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
        let export_expires_at = if operation.kind == OperationKind::Export
            && operation.status == OperationStatus::Completed
        {
            Some(
                completed_at
                    .checked_add(self.store.config.export_retention)
                    .map_err(|_| DataSubjectError::Configuration)?,
            )
        } else {
            None
        };
        let status = serde_json::to_value(operation.status)?;
        Ok(store_worker::ResultRow {
            operation_id: operation.operation_id,
            status: status.as_str().ok_or(DataSubjectError::Result)?.to_owned(),
            completed_at,
            categories: serde_json::to_value(operation.categories)?,
            restrictions: serde_json::to_value(operation.restrictions)?,
            receipt: serde_json::to_value(receipt)?,
            parts: serde_json::to_value(operation.parts)?,
            export_expires_at,
        })
    }
}

/// The current time at PostgreSQL's microsecond precision, so signed receipts match stored rows.
fn now_in_micros(now: Timestamp) -> Result<Timestamp, DataSubjectError> {
    now.round(
        TimestampRound::new()
            .smallest(Unit::Microsecond)
            .mode(RoundMode::Trunc),
    )
    .map_err(|_| DataSubjectError::Result)
}

fn storage_failed(cause: &(impl std::error::Error + 'static)) -> DataSubjectError {
    tracing::warn!(
        error = error_without_values(cause),
        "data subject storage failed"
    );
    DataSubjectError::Database
}

/// Logs the errors that were not logged where they became a [`DataSubjectError`].
fn execution_unavailable(error: DataSubjectError) -> JobError {
    let failed = JobError::retryable("execution_unavailable");
    match error {
        DataSubjectError::Database | DataSubjectError::Unavailable | DataSubjectError::Jobs => {
            failed
        }
        error => failed.log_cause(&error),
    }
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

impl<P, D, X, A, C> JobHandler for DataSubjectHandler<P, D, X, A, C>
where
    P: DataSubjectProduct,
    D: IdentityAccountDeleter,
    X: DataSubjectExportProduct,
    A: TransactionalAuditEvents + 'static,
    C: Clock,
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
                    .map_err(|error| {
                        JobError::permanent("invalid_execution_payload").log_cause(&error)
                    })?;
                (payload.operation_id, Some(payload.subjects), 0)
            }
            FINALIZATION_JOB_TYPE => {
                let payload: FinalizationPayload = serde_json::from_value(job.payload.clone())
                    .map_err(|error| {
                        JobError::permanent("invalid_finalization_payload").log_cause(&error)
                    })?;
                (
                    payload.operation_id,
                    None,
                    payload.check_count.saturating_add(1),
                )
            }
            _ => return Err(JobError::permanent("unsupported_job_type")),
        };
        self.execute(job, &cancellation, id, subjects, check_count)
            .await
            .map_err(execution_unavailable)
    }
}
