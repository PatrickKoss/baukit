use std::future::Future;

use jiff::Timestamp;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    access::{Caller, Permission},
    client_grant::RecheckError,
    pending_action::{PendingAction, PendingActionStoreError},
};

/// What [`ActionRunner::run_in`] did.
#[derive(Debug)]
pub enum ActionRun<T> {
    /// It wrote what the user approved.
    Done(T),
    /// The object is gone or has another version than the one that the user approved. The approval
    /// rolls back and answers `409 action_outdated`. When the credential that asked has ended, it
    /// cancels the action instead, as for an object that did not change.
    Outdated,
    /// [`Caller::reserve_spend`] refused the spend. The approval rolls back and answers with its reason,
    /// such as `429 grant_limit_reached`.
    Refused(RecheckError),
}

/// Runs the actions of a product inside the transaction of their approval.
///
/// For an approval the methods run in the order [`begin`](Self::begin), [`run_in`](Self::run_in),
/// [`record_in`](Self::record_in), [`commit`](Self::commit). Between `run_in` and `record_in` the store
/// checks that the credential that asked still allows the action, and counts one write on its daily
/// limit. So `run_in` never calls [`Caller::recheck`]. A spend calls [`Caller::reserve_spend`]. An error
/// rolls everything back, and the action still waits.
///
/// For a rejection they are `begin` and [`record_rejection_in`](Self::record_rejection_in).
///
/// A method must not commit or roll back the transaction that it gets.
pub trait ActionRunner: Send + Sync + 'static {
    /// What a finished action hands to [`record_in`](Self::record_in) and [`commit`](Self::commit).
    type Done: Send + Sync;

    /// Begins the transaction that stores, approves or rejects an action.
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
    /// `caller` is the agent that asked. It may use the permissions of the action and nothing else, and
    /// only what the approving user may do now. A send to another system does not belong here: enqueue
    /// a job with the id of the action as its key, and call
    /// [`claim_approved_send`](super::claim_approved_send) in the job.
    fn run_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        caller: &Caller,
        action: &PendingAction,
    ) -> impl Future<Output = Result<ActionRun<Self::Done>, PendingActionStoreError>> + Send;

    /// Names the objects that [`run_in`](Self::run_in) touched, for each permission of the action, like
    /// [`Touches`](crate::access::Touches). A move names both containers.
    ///
    /// The store compares them with what the user chose for the credential at this moment. The default
    /// names none, and then nobody can approve an action of a credential with chosen objects.
    fn touched(&self, _action: &PendingAction, _done: &Self::Done) -> Vec<(Permission, Vec<Uuid>)> {
        Vec::new()
    }

    /// Records the audit or activity entry of the write, with the [`Via`](baukit_audit::Via) of
    /// `caller`.
    ///
    /// Write the id of `action` into the entry and that the user approved it in a session, for example as
    /// `ActivityDecision::Approved` of `baukit_audit::activity`. The row of the action is gone after 30
    /// days, and then the entry is the only proof.
    fn record_in(
        &self,
        connection: &mut PgConnection,
        caller: &Caller,
        action: &PendingAction,
        done: &Self::Done,
        at: Timestamp,
    ) -> impl Future<Output = Result<(), PendingActionStoreError>> + Send;

    /// Records that the user rejected `action`, with its agent, its kind and its id.
    ///
    /// The action has no payload any more. An entry that names what it was about would keep what the
    /// rejection removed.
    fn record_rejection_in(
        &self,
        connection: &mut PgConnection,
        action: &PendingAction,
        at: Timestamp,
    ) -> impl Future<Output = Result<(), PendingActionStoreError>> + Send;

    /// Commits the transaction of an approval. Implement it when the product has to do something around
    /// its commits.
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
