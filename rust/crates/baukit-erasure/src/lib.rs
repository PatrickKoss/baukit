//! Erase product data atomically and choose whether to delete the identity account.
#![deny(missing_docs)]

#[cfg(feature = "api-providers")]
mod api;
mod capture;
#[cfg(any(feature = "api-providers", feature = "keycloak"))]
mod egress;
#[cfg(feature = "activity")]
mod feed;
mod hash;
pub mod kernel;
#[cfg(feature = "keycloak")]
mod keycloak;
mod lent;
#[cfg(feature = "test-support")]
mod memory;
mod metrics;
mod model;
mod port;
mod postgres;
mod store;
mod system_writes;
#[cfg(feature = "test-support")]
pub mod test_support;
mod trace;
mod worker;
mod write_fence;

use std::{future::Future, pin::Pin, sync::Arc};

#[cfg(feature = "api-providers")]
pub use api::{ApiDeletionConfig, ClerkAccountDeleter, WorkOsAccountDeleter};
pub use capture::CassetteErasure;
#[cfg(feature = "activity")]
pub use feed::{FeedAuditEvents, FeedScope, with_security_feed};
pub use hash::{ERASURE_HASH_RING, ErasureHashKeys};
#[cfg(feature = "keycloak")]
pub use keycloak::{KeycloakAccountDeleter, KeycloakDeletionConfig};
#[cfg(feature = "test-support")]
pub use memory::{ErasureSnapshot, MemoryErasureService, MemoryErasureStore, MemoryUnitOfWork};
pub use metrics::ERASURE_STEPS_TOTAL;
pub use model::{
    DynProductErasure, ErasureError, ErasureOutcome, ErasurePreflight, ErasureState,
    ProductErasure, is_profile_erased,
};
pub use port::{ErasureAudit, ErasureStore, KeyReceipt, SagaStep};
pub use postgres::{
    ErasedSubject, ErasureHashRows, PgUnitOfWork, PostgresErasureStore, reject_fenced_subject,
};
pub use store::{ErasureService, IdentityRetention, PostgresErasureService};
pub use system_writes::SystemWrites;
pub use trace::{ErasureTrace, observe_deletion_status};
pub use worker::IdentityDeletionHandler;
pub use write_fence::{
    WriteFence, begin_fenced_write, try_begin_fenced_write, try_begin_fenced_write_or,
    with_system_writes, with_write_fence,
};

/// Reference migration to copy after the baukit-jobs migrations.
pub const POSTGRES_MIGRATION_SQL: &str = include_str!("../migrations/0001_erasure.sql");
/// Reference migration to copy after 0001 erasure.
pub const POSTGRES_REONBOARDING_MIGRATION_SQL: &str =
    include_str!("../migrations/0002_erasure_reonboarding.sql");
/// Reference migration to copy after 0002. A non-UUID `operationId` in a failed job no longer
/// aborts the job's status update.
pub const POSTGRES_OPERATION_ID_GUARD_MIGRATION_SQL: &str =
    include_str!("../migrations/0003_erasure_operation_id_guard.sql");
/// Reference migration to copy after 0003. Requeueing a failed identity job reopens its failed
/// operation in the same transaction, and the migration reopens failed operations whose job is
/// already pending or running.
pub const POSTGRES_OPERATION_REQUEUE_MIGRATION_SQL: &str =
    include_str!("../migrations/0004_erasure_operation_requeue.sql");
/// Reference migration to copy after 0004 and after
/// [`DATA_KEYS_MIGRATION_SQL`](baukit_credential_vault::managed::DATA_KEYS_MIGRATION_SQL). Fences and
/// operations name the key that hashed them. It fails while either table holds a row of the
/// configured secret that earlier releases hashed with.
pub const POSTGRES_HASH_KEYS_MIGRATION_SQL: &str =
    include_str!("../migrations/0005_erasure_hash_keys.sql");
/// Reference migration to copy after 0005. It creates the `erasure_job_failed` trigger on
/// `job_outbox` again, for a product that dropped it. 0003 and 0004 replace only its function.
pub const POSTGRES_JOB_TRIGGER_MIGRATION_SQL: &str =
    include_str!("../migrations/0006_erasure_job_trigger.sql");
/// Reference migration to copy after 0006. A cancelled identity job ends as failed, which fails its
/// operation, so an operator can requeue it. The migration repairs operations that an earlier
/// cancellation left pending.
pub const POSTGRES_CANCELLED_JOB_MIGRATION_SQL: &str =
    include_str!("../migrations/0007_erasure_cancelled_job.sql");
/// Reference migration to copy after 0007. It makes a key hash unique for its subject and runs
/// outside a transaction.
pub const POSTGRES_SUBJECT_KEY_INDEX_MIGRATION_SQL: &str =
    include_str!("../migrations/0008_erasure_subject_key_index.sql");
/// Reference migration to copy after 0008. It drops the constraint that kept a key hash unique over
/// all subjects, so a key that another subject used counts as unused. Apply it before the binaries
/// of this release start.
pub const POSTGRES_SUBJECT_KEYS_MIGRATION_SQL: &str =
    include_str!("../migrations/0009_erasure_subject_keys.sql");
/// Durable job identifier.
pub const IDENTITY_DELETE_JOB_TYPE: &str = "identity.account.delete";

/// Safe failure classes. Errors never include provider bodies, subjects, or credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IdentityDeletionError {
    /// Network, token acquisition, rate limit, or server failure.
    #[error("identity deletion temporarily unavailable")]
    Retryable,
    /// Invalid request or missing provider permission.
    #[error("identity deletion rejected permanently")]
    Permanent,
    /// The provider's circuit is open or its client is saturated; no request was sent.
    ///
    /// The job runner defers the job by `retry_after`. The first `WorkerConfig::max_deferrals`
    /// deferrals consume no attempt, each later one does, and the last attempt fails the erasure.
    #[error("identity provider unavailable")]
    Unavailable {
        /// Time until the provider's client admits a call again.
        retry_after: std::time::Duration,
    },
}

/// Provider-neutral account deletion. An account the provider reports as missing is
/// successful deletion; an unexplained `404` is not.
///
/// The provider must never assign a deleted subject id to a new account, as
/// [OpenID Connect Core](https://openid.net/specs/openid-connect-core-1_0.html#ClaimStability)
/// requires. A worker that lost its lease may still send its delete after the erasure completed.
pub trait IdentityAccountDeleter: Send + Sync + 'static {
    /// Deletes the account and its provider sessions.
    fn delete_account<'a>(
        &'a self,
        subject: &'a str,
    ) -> impl Future<Output = Result<(), IdentityDeletionError>> + Send + 'a;

    /// Checks that the configured endpoint answers like the provider, for readiness.
    /// A misconfigured base URL must fail here instead of turning every deletion into a 404.
    fn probe(&self) -> impl Future<Output = Result<(), IdentityDeletionError>> + Send {
        async { Ok(()) }
    }
}

impl<T: IdentityAccountDeleter + ?Sized> IdentityAccountDeleter for Arc<T> {
    fn delete_account<'a>(
        &'a self,
        subject: &'a str,
    ) -> impl Future<Output = Result<(), IdentityDeletionError>> + Send + 'a {
        (**self).delete_account(subject)
    }
    fn probe(&self) -> impl Future<Output = Result<(), IdentityDeletionError>> + Send {
        (**self).probe()
    }
}

/// Deleter type for [`IdentityRetention::Retain`], which never deletes an account.
#[derive(Clone, Copy, Debug)]
pub enum NoAccountDeleter {}

impl IdentityAccountDeleter for NoAccountDeleter {
    async fn delete_account(&self, _subject: &str) -> Result<(), IdentityDeletionError> {
        match *self {}
    }
}

/// Object-safe form of [`IdentityAccountDeleter`] for a deleter picked at runtime and held as
/// `Arc<dyn DynIdentityAccountDeleter>`. Every deleter implements it.
pub trait DynIdentityAccountDeleter: Send + Sync + 'static {
    /// Boxed [`IdentityAccountDeleter::delete_account`].
    fn delete_account_boxed<'a>(
        &'a self,
        subject: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), IdentityDeletionError>> + Send + 'a>>;
    /// Boxed [`IdentityAccountDeleter::probe`].
    fn probe_boxed(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<(), IdentityDeletionError>> + Send + '_>>;
}

impl<T: IdentityAccountDeleter> DynIdentityAccountDeleter for T {
    fn delete_account_boxed<'a>(
        &'a self,
        subject: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), IdentityDeletionError>> + Send + 'a>> {
        Box::pin(self.delete_account(subject))
    }
    fn probe_boxed(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<(), IdentityDeletionError>> + Send + '_>> {
        Box::pin(self.probe())
    }
}

impl IdentityAccountDeleter for dyn DynIdentityAccountDeleter {
    async fn delete_account(&self, subject: &str) -> Result<(), IdentityDeletionError> {
        self.delete_account_boxed(subject).await
    }
    async fn probe(&self) -> Result<(), IdentityDeletionError> {
        self.probe_boxed().await
    }
}

/// Pure helpers and SQL exposed for fuzz targets and agreement tests. Not a stable API.
#[doc(hidden)]
pub mod internals {
    #[cfg(any(feature = "api-providers", feature = "keycloak"))]
    pub use crate::egress::{MissingUserDialect, body_says_missing, user_url};
    pub use crate::postgres::REJECTED_SESSION_SQL;
    pub use crate::trace::observe_deletion_status_with;
    pub use crate::worker::parse_payload;
}

// Compiles the README's examples so they cannot drift from the API.
#[doc = include_str!("../README.md")]
#[cfg(doctest)]
struct ReadmeDoctests;
