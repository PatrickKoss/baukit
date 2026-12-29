use std::future::Future;

use jiff::Timestamp;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use crate::{
    access::Caller,
    pending_action::{PendingAction, PendingActionStoreError},
};

/// What [`ActionRunner::run_in`] did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActionRun<T> {
    /// It wrote what the user approved.
    Done(T),
    /// The object is gone or has another version than the one that the user approved. The approval
    /// rolls back and answers `409 action_outdated`.
    Outdated,
}

/// Runs the actions of a product inside the transaction of their approval.
///
/// The methods run in the order [`begin`](Self::begin), [`run_in`](Self::run_in),
/// [`record_in`](Self::record_in), [`commit`](Self::commit). Between `run_in` and `record_in` the store
/// checks that the credential that asked still allows the action, and counts one write on its daily
/// limit. So `run_in` never calls [`Caller::recheck`]. An error rolls everything back, and the action
/// still waits.
///
/// A method must not commit or roll back the transaction that it gets.
pub trait ActionRunner: Send + Sync + 'static {
    /// What a finished action hands to [`record_in`](Self::record_in) and [`commit`](Self::commit).
    type Done: Send + Sync;

    /// Begins the transaction that stores or approves an action.
    ///
    /// Use `baukit_erasure::begin_fenced_write` in a product with account erasure, or a request that
    /// ends after the erasure leaves a row or writes for the erased account. A product whose audit
    /// entries need a lock takes it here too.
    fn begin(
        &self,
        pool: &PgPool,
    ) -> impl Future<Output = Result<Transaction<'static, Postgres>, PendingActionStoreError>> + Send;

    /// Writes what `action` asks for, only if the object still has the version in the payload.
    ///
    /// `caller` is the agent that asked. It may use the permissions of the action and nothing else. A
    /// send to another system does not belong here: enqueue a job with the id of the action as its
    /// idempotency key, and call [`recheck_approved_send`](super::recheck_approved_send) in the job.
    fn run_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        caller: &Caller,
        action: &PendingAction,
    ) -> impl Future<Output = Result<ActionRun<Self::Done>, PendingActionStoreError>> + Send;

    /// Records the audit or activity entry of the write, with the [`Via`](baukit_audit::Via) of
    /// `caller`.
    fn record_in(
        &self,
        connection: &mut PgConnection,
        caller: &Caller,
        action: &PendingAction,
        done: &Self::Done,
        at: Timestamp,
    ) -> impl Future<Output = Result<(), PendingActionStoreError>> + Send;

    /// Commits the transaction. Implement it when the product has to do something around its commits.
    fn commit(
        &self,
        transaction: Transaction<'static, Postgres>,
        _done: Self::Done,
    ) -> impl Future<Output = Result<(), PendingActionStoreError>> + Send {
        async move {
            transaction
                .commit()
                .await
                .map_err(PendingActionStoreError::new)
        }
    }
}
