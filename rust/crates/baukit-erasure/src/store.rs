//! The erasure service: the saga's erase step and its inline identity deletion, driven
//! through the [`ErasureStore`] port.

use crate::kernel::{DeletionAnswer, ReplayDecision, replay_decision};
use crate::metrics::{Step, record_result};
use crate::port::{ErasureAudit, ErasureStore, KeyReceipt, SagaStep};
use crate::trace::Event;
use crate::{
    ErasureError, ErasureOutcome, ErasurePreflight, ErasureState, IDENTITY_DELETE_JOB_TYPE,
    IdentityAccountDeleter, IdentityDeletionError, PostgresErasureStore, ProductErasure,
};
use baukit_audit::{AuditAction, NoAuditEvents};
use baukit_core::clock::{Clock, SystemClock};
use baukit_http::IdempotencyKeyRule;
use baukit_jobs::NewJob;
use baukit_trace::{always, reachable};
use jiff::{SignedDuration, Timestamp};
use std::{collections::BTreeSet, future::Future, time::Duration};
use tracing::Instrument as _;
use uuid::Uuid;

/// Time past the inline timeout before a worker may claim the identity job.
const INLINE_RESERVATION_MARGIN: Duration = Duration::from_secs(5);
const MIN_KEY_BYTES: usize = 16;
const MAX_KEY_BYTES: usize = 128;

/// `CompletedMeansErased` of `models/ErasureSaga`: an operation completes
/// only on a provider answer that says the account is gone.
pub(crate) fn assert_identity_erased(answer: Option<DeletionAnswer>, path: &'static str) {
    let erased = matches!(
        answer,
        Some(DeletionAnswer::Deleted | DeletionAnswer::MissingAccount)
    );
    always!(erased, "erasure.saga.completed_means_erased", { path: path });
    reachable!("erasure.saga.identity_completed", { path: path });
}
/// Whether product erasure also deletes the identity provider account.
///
/// `D` is the [`IdentityAccountDeleter`]; Retain mode names [`crate::NoAccountDeleter`].
#[derive(Clone)]
pub enum IdentityRetention<D> {
    /// Deletes the provider account through a durable job and bounded inline attempt.
    Delete {
        /// Provider-neutral account deletion implementation.
        deleter: D,
        /// Provider id matching the registered worker handler.
        provider_id: String,
        /// Whole-provider-call budget, including token acquisition.
        /// No database connection or lock is held during the call. Workers leave the
        /// queued job alone until this budget plus a 5 s margin has passed, so keep it short.
        inline_timeout: Duration,
        /// Maximum durable worker attempts.
        max_attempts: u32,
    },
    /// Keeps the provider account and sessions. A fresh login can re-onboard after completion.
    Retain,
}
/// Coordinates product erasure and the chosen identity retention mode.
///
/// `A` records a `subject_erased` audit entry in the erasure's unit of work; see
/// [`Self::with_audit_events`]. `S` is the [`ErasureStore`].
#[derive(Clone)]
pub struct ErasureService<D, A = NoAuditEvents, S = PostgresErasureStore> {
    pub(crate) store: S,
    identity_retention: IdentityRetention<D>,
    audit: A,
}
/// The service on the PostgreSQL store.
pub type PostgresErasureService<D, A = NoAuditEvents, C = SystemClock> =
    ErasureService<D, A, PostgresErasureStore<C>>;

impl<D, A, S> ErasureService<D, A, S> {
    /// Records every erasure through `audit`, in the same unit of work as the erasure.
    #[must_use]
    pub fn with_audit_events<B>(self, audit: B) -> ErasureService<D, B, S> {
        ErasureService {
            store: self.store,
            identity_retention: self.identity_retention,
            audit,
        }
    }
    /// The audit sink erasures record through.
    pub const fn audit_events(&self) -> &A {
        &self.audit
    }
    /// Receipt and fence store for status handlers and subject resolution.
    pub const fn store(&self) -> &S {
        &self.store
    }
    pub(crate) const fn identity_retention(&self) -> &IdentityRetention<D> {
        &self.identity_retention
    }
}
impl<D, A, S: ErasureStore> ErasureService<D, A, S> {
    /// The clock the service and its store read time from.
    pub fn clock(&self) -> &S::Clock {
        self.store.clock()
    }
}
impl<D: IdentityAccountDeleter, S: ErasureStore> ErasureService<D, NoAuditEvents, S> {
    /// Builds a service with an explicit identity retention mode.
    /// Delete mode requires a nonempty provider id, nonzero timeout and attempts.
    ///
    /// # Errors
    ///
    /// [`ErasureError::Configuration`] in delete mode with a blank provider id, zero inline
    /// timeout, or zero max attempts.
    pub fn new(store: S, identity_retention: IdentityRetention<D>) -> Result<Self, ErasureError> {
        if let IdentityRetention::Delete {
            provider_id,
            inline_timeout,
            max_attempts,
            ..
        } = &identity_retention
            && (provider_id.trim().is_empty() || inline_timeout.is_zero() || *max_attempts == 0)
        {
            return Err(ErasureError::Configuration);
        }
        Ok(Self {
            store,
            identity_retention,
            audit: NoAuditEvents,
        })
    }
}
impl<D: IdentityAccountDeleter, A, S> ErasureService<D, A, S> {
    /// Readiness check for the identity provider in delete mode. Register it with the
    /// readiness registry so a wrong base URL keeps the service unready.
    ///
    /// # Errors
    ///
    /// The deleter's [`IdentityDeletionError`] when its endpoint does not answer like the
    /// provider. Retain mode always succeeds.
    /// The returned future is `Send` for every deleter, including `Arc<dyn DynIdentityAccountDeleter>`.
    pub fn probe_identity_provider(
        &self,
    ) -> impl Future<Output = Result<(), IdentityDeletionError>> + Send + '_ {
        let deleter = match &self.identity_retention {
            IdentityRetention::Delete { deleter, .. } => Some(deleter),
            IdentityRetention::Retain => None,
        };
        async move {
            match deleter {
                Some(deleter) => deleter.probe().await,
                None => Ok(()),
            }
        }
    }
}
impl<D, A, S> ErasureService<D, A, S>
where
    D: IdentityAccountDeleter,
    A: ErasureAudit<S::UnitOfWork>,
    S: ErasureStore,
{
    /// Checks the key, subject, replay receipt and session fence without writes or locks.
    ///
    /// Use this before external notifications. `erase` repeats every check under
    /// its locks because this result does not reserve the key or subject.
    ///
    /// # Errors
    ///
    /// [`ErasureError::InvalidKey`] for a key that is not a 16 to 128 byte header value,
    /// [`ErasureError::Configuration`] for an empty subject, [`ErasureError::InvalidSubject`] for
    /// any other subject the kernel rejects, [`ErasureError::Conflict`] when the
    /// key belongs to another subject, [`ErasureError::ProfileErased`] for a fenced session, and
    /// [`ErasureError::Database`] or [`ErasureError::Receipt`] when the lookup fails or the
    /// stored response does not decode.
    pub async fn preflight(
        &self,
        subject: &str,
        authenticated_at: Option<Timestamp>,
        key: &str,
    ) -> Result<ErasurePreflight, ErasureError> {
        validate_request(subject, key)?;
        let previous = self.store.peek_receipt_for_key(subject, key).await?;
        if let Some(outcome) = replay_outcome(previous)? {
            return Ok(ErasurePreflight::Replay(outcome));
        }
        if self.store.is_fenced(subject, authenticated_at).await? {
            return Err(ErasureError::ProfileErased);
        }
        Ok(ErasurePreflight::Proceed)
    }
    /// Erases once under key and subject locks. Replays never call product deletion again.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::preflight`], [`ErasureError::Database`] when product deletion or the
    /// commit fails, and [`ErasureError::Jobs`] when queueing identity deletion fails.
    /// [`ErasureError::SubjectsChanged`] when [`ProductErasure::further_subjects`] named a new
    /// subject under the locks. A failed
    /// inline provider call is logged and returns the pending outcome.
    /// The returned future is `Send` for every deleter, including `Arc<dyn DynIdentityAccountDeleter>`.
    pub fn erase<'a, P: ProductErasure<S::UnitOfWork> + ?Sized>(
        &'a self,
        subject: &'a str,
        authenticated_at: Option<Timestamp>,
        key: &'a str,
        product: &'a P,
    ) -> impl Future<Output = Result<ErasureOutcome, ErasureError>> + Send + 'a {
        let request = validate_request(subject, key);
        let span = tracing::info_span!("erasure step", step = Step::ProductErase.as_str());
        let erased = async move {
            request?;
            self.prepare_trace().await?;
            let mut work = self.store.begin().await?;
            self.store.lock_key(&mut work, key).await?;
            let previous = self.store.receipt_for_key(&mut work, subject, key).await?;
            if let Some(outcome) = replay_outcome(previous)? {
                return Ok(outcome);
            }
            let further = self.lock_subjects(&mut work, subject, product).await?;
            self.store
                .guard(&mut work, subject, authenticated_at)
                .await?;
            self.emit(&mut work, subject, Event::erase_lock()).await?;
            product.erase(&mut work, subject).await?;
            self.store
                .require_open(&mut work, "ProductErasure::erase")
                .await?;
            self.emit(&mut work, subject, Event::erase_product())
                .await?;
            let outcome = ErasureOutcome {
                status: ErasureState::Pending,
                operation_id: Uuid::now_v7(),
                completed_at: None,
            };
            self.store
                .record_operation(&mut work, subject, key, &outcome)
                .await?;
            for further_subject in &further {
                self.store.fence_subject(&mut work, further_subject).await?;
            }
            self.record_erased(&mut work, subject, outcome.operation_id)
                .await?;
            let IdentityRetention::Delete {
                deleter,
                provider_id,
                inline_timeout,
                max_attempts,
            } = &self.identity_retention
            else {
                let completed = self.store.complete(&mut work, outcome.operation_id).await?;
                self.store.commit(work).await?;
                return Ok(completed);
            };
            let payload = serde_json::json!({"subject": subject, "providerId": provider_id, "operationId": outcome.operation_id});
            let now = self.store.clock().now();
            let job = NewJob::new_at(IDENTITY_DELETE_JOB_TYPE, payload, *max_attempts, now)
                .idempotency_key(outcome.operation_id.to_string())
                .run_after(reservation_end(now, *inline_timeout)?);
            let job_id = self.store.enqueue_job(&mut work, job).await?;
            self.emit(&mut work, subject, Event::erase_commit()).await?;
            self.store.commit(work).await?;
            Ok(self
                .attempt_inline(subject, job_id, outcome, deleter, *inline_timeout)
                .await)
        };
        async move { record_result(Step::ProductErase, erased.await) }.instrument(span)
    }
    /// Locks `subject` and the product's further subjects in one call and returns the further ones.
    /// The product names them once to learn what to lock and once under the locks, where a guarded
    /// write can no longer link another.
    async fn lock_subjects<P: ProductErasure<S::UnitOfWork> + ?Sized>(
        &self,
        work: &mut S::UnitOfWork,
        subject: &str,
        product: &P,
    ) -> Result<BTreeSet<String>, ErasureError> {
        let named = further_subjects(work, subject, product).await?;
        let subjects: Vec<&str> = named.iter().map(String::as_str).chain([subject]).collect();
        self.store.lock_subjects(work, &subjects).await?;
        let further = further_subjects(work, subject, product).await?;
        self.store
            .require_open(work, "ProductErasure::further_subjects")
            .await?;
        if further.is_subset(&named) {
            Ok(further)
        } else {
            Err(ErasureError::SubjectsChanged)
        }
    }
    async fn record_erased(
        &self,
        work: &mut S::UnitOfWork,
        subject: &str,
        operation_id: Uuid,
    ) -> Result<(), ErasureError> {
        let action = AuditAction::SubjectErased {
            account: subject,
            request_id: operation_id,
            by_subject: true,
        };
        self.audit
            .record_erased(work, action, self.store.clock().now())
            .await?;
        self.store
            .require_open(work, "TransactionalAuditEvents::record_in")
            .await
    }
}
impl<D, A, S: ErasureStore> ErasureService<D, A, S> {
    /// The model covers delete mode only, so retain mode records no trace lines.
    const fn traced(&self) -> bool {
        matches!(self.identity_retention, IdentityRetention::Delete { .. })
    }
    async fn prepare_trace(&self) -> Result<(), ErasureError> {
        if self.traced() {
            self.store.prepare_trace().await
        } else {
            Ok(())
        }
    }
    /// Emits `event` in `work`. Retain mode logs only its protocol span event.
    pub(crate) async fn emit(
        &self,
        work: &mut S::UnitOfWork,
        subject: &str,
        event: Event,
    ) -> Result<(), ErasureError> {
        if self.traced() {
            self.store.emit(work, subject, SagaStep(event)).await
        } else {
            crate::trace::protocol(event);
            Ok(())
        }
    }
    /// Emits `event` on its own. Retain mode logs only its protocol span event.
    pub(crate) async fn emit_now(&self, subject: &str, event: Event) -> Result<(), ErasureError> {
        if self.traced() {
            self.store.emit_now(subject, SagaStep(event)).await
        } else {
            crate::trace::protocol(event);
            Ok(())
        }
    }
}

async fn further_subjects<U, P: ProductErasure<U> + ?Sized>(
    work: &mut U,
    subject: &str,
    product: &P,
) -> Result<BTreeSet<String>, ErasureError> {
    let mut further = BTreeSet::from_iter(product.further_subjects(work, subject).await?);
    further.remove(subject);
    for further_subject in &further {
        validate_subject(further_subject)?;
    }
    Ok(further)
}

/// Keeps workers off a job while its inline attempt runs without a database lock.
fn reservation_end(now: Timestamp, inline_timeout: Duration) -> Result<Timestamp, ErasureError> {
    let reserved = inline_timeout
        .checked_add(INLINE_RESERVATION_MARGIN)
        .and_then(|reserved| SignedDuration::try_from(reserved).ok())
        .ok_or(ErasureError::Configuration)?;
    now.checked_add(reserved)
        .map_err(|_| ErasureError::Configuration)
}

fn validate_request(subject: &str, key: &str) -> Result<(), ErasureError> {
    let value = axum::http::HeaderValue::from_str(key).map_err(|_| ErasureError::InvalidKey)?;
    IdempotencyKeyRule::new(MIN_KEY_BYTES, MAX_KEY_BYTES)
        .parse(&value)
        .map_err(|_| ErasureError::InvalidKey)?;
    validate_subject(subject)
}

pub(crate) fn validate_subject(subject: &str) -> Result<(), ErasureError> {
    if subject.is_empty() {
        return Err(ErasureError::Configuration);
    }
    if !crate::kernel::is_well_formed_subject(subject) {
        return Err(ErasureError::InvalidSubject);
    }
    Ok(())
}

fn replay_outcome(previous: Option<KeyReceipt>) -> Result<Option<ErasureOutcome>, ErasureError> {
    let same_subject = previous
        .as_ref()
        .is_some_and(|receipt| receipt.same_subject);
    match (replay_decision(previous.is_some(), same_subject), previous) {
        (ReplayDecision::Replay, Some(receipt)) => {
            Ok(Some(serde_json::from_value(receipt.response)?))
        }
        (ReplayDecision::Conflict, _) => Err(ErasureError::Conflict),
        _ => Ok(None),
    }
}

#[path = "store_inline.rs"]
mod inline;
