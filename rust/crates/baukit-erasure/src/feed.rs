use std::future::Future;

use baukit_audit::{
    AffectedAccount, AuditAction, AuditError, AuditEvents, NewActivity, SecurityActivity,
    TransactionalActivityLog, TransactionalAuditEvents, Via,
};
use jiff::Timestamp;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::WriteFence;

/// The account whose activity feed gets the copies, and the credential of the caller.
#[derive(Clone)]
pub struct FeedScope {
    affected: Uuid,
    via: Via,
    fence: WriteFence,
}

impl FeedScope {
    /// Copies go to the feed of the account `affected`. `fence` names the same account by its authentication
    /// subject, the name it has in every [`AuditAction`].
    ///
    /// Take `via` from the authenticated principal, never from a request body. For an action of support, open
    /// the scope of the user whose data it touches, and give the fence the time that user's profile was created.
    #[must_use]
    pub const fn new(affected: Uuid, via: Via, fence: WriteFence) -> Self {
        Self {
            affected,
            via,
            fence,
        }
    }

    fn entry_for(&self, action: &AuditAction<'_>) -> Option<NewActivity<SecurityActivity>> {
        AffectedAccount {
            id: self.affected,
            subject: self.fence.subject(),
            via: self.via,
        }
        .entry_for(action)
    }
}

tokio::task_local! {
    static CURRENT_FEED: FeedScope;
}

fn current() -> Option<FeedScope> {
    CURRENT_FEED.try_with(Clone::clone).ok()
}

/// Runs `future` with `scope` as the scope for [`FeedAuditEvents`]. An inner scope replaces an outer one.
///
/// The scope belongs to the task. A future that the request spawns on another task writes no copies, so give
/// it a scope of its own.
pub fn with_security_feed<F: Future>(
    scope: FeedScope,
    future: F,
) -> impl Future<Output = F::Output> {
    CURRENT_FEED.scope(scope, future)
}

/// Records each action with `A` and copies the ones a user may see into the activity feed `L`, in the same
/// transaction.
///
/// It copies only inside [`with_security_feed`], and only an action on the account of that scope. Outside it
/// records like `A` alone. [`AffectedAccount::entry_for`] says which actions a user may see.
///
/// A copy takes the subject lock of the erasure and checks the fence first. After an erasure the audit entry is
/// still written, but no copy, so a late write does not bring the feed back. The lock belongs to the
/// transaction, so end an open fenced write of the same request before a call to
/// [`AuditEvents::record`], as for [`crate::begin_fenced_write`].
#[derive(Clone, Debug)]
pub struct FeedAuditEvents<A, L> {
    audit: A,
    feed: L,
}

impl<A, L> FeedAuditEvents<A, L> {
    /// Records with `audit` and copies into `feed`. Both tables and the fence are in one database.
    #[must_use]
    pub const fn new(audit: A, feed: L) -> Self {
        Self { audit, feed }
    }
}

impl<A: TransactionalAuditEvents, L: TransactionalActivityLog> FeedAuditEvents<A, L> {
    async fn record_both(
        &self,
        connection: &mut PgConnection,
        action: AuditAction<'_>,
        copy: NewActivity<SecurityActivity>,
        fence: &WriteFence,
        at: Timestamp,
    ) -> Result<(), AuditError> {
        let admitted = fence.admits(&mut *connection).await.map_err(store)?;
        self.audit.record_in(&mut *connection, action, at).await?;
        if admitted {
            self.feed
                .record_in(connection, copy, at)
                .await
                .map_err(store)?;
        }
        Ok(())
    }
}

impl<A: TransactionalAuditEvents, L: TransactionalActivityLog> AuditEvents
    for FeedAuditEvents<A, L>
{
    async fn record(&self, action: AuditAction<'_>, at: Timestamp) -> Result<(), AuditError> {
        let Some((scope, copy)) = copy_of(&action) else {
            return self.audit.record(action, at).await;
        };
        let mut transaction = scope.fence.begin_unguarded().await?;
        self.record_both(&mut transaction, action, copy, &scope.fence, at)
            .await?;
        transaction.commit().await?;
        Ok(())
    }
}

impl<A: TransactionalAuditEvents, L: TransactionalActivityLog> TransactionalAuditEvents
    for FeedAuditEvents<A, L>
{
    /// Inside a scope the transaction holds the subject lock from its start, on the pool of the fence. An
    /// erasure takes that lock before it touches a row, so the two cannot deadlock.
    async fn begin(&self, pool: &PgPool) -> Result<Transaction<'static, Postgres>, AuditError> {
        match current() {
            Some(scope) => scope.fence.begin().await.map_err(store),
            None => self.audit.begin(pool).await,
        }
    }

    /// Inside a scope it takes the subject lock. Begin the transaction with [`Self::begin`] or
    /// [`crate::begin_fenced_write`], so that it holds the lock before its first row. After a plain
    /// `pool.begin()` and a change of a row, an erasure can hold the lock and wait for that row while this
    /// call waits for the lock. PostgreSQL then ends one of the two with 40P01.
    async fn record_in(
        &self,
        connection: &mut PgConnection,
        action: AuditAction<'_>,
        at: Timestamp,
    ) -> Result<(), AuditError> {
        let Some((scope, copy)) = copy_of(&action) else {
            return self.audit.record_in(connection, action, at).await;
        };
        self.record_both(connection, action, copy, &scope.fence, at)
            .await
    }
}

fn copy_of(action: &AuditAction<'_>) -> Option<(FeedScope, NewActivity<SecurityActivity>)> {
    let scope = current()?;
    let copy = scope.entry_for(action)?;
    Some((scope, copy))
}

fn store(error: impl std::error::Error + Send + Sync + 'static) -> AuditError {
    AuditError::Store(Box::new(error))
}
