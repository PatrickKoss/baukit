use std::future::Future;

use baukit_core::clock::{Clock, SystemClock};
use jiff::Timestamp;
#[cfg(feature = "activity")]
use sqlx::PgConnection;
use sqlx::{PgPool, Postgres, Transaction};

use crate::{ErasureError, PostgresErasureStore, postgres::ScopedWrites};

/// The authenticated session whose product writes must pass the erasure fence.
#[derive(Clone)]
pub struct WriteFence {
    store: PostgresErasureStore,
    subject: String,
    authenticated_at: Option<Timestamp>,
}

impl WriteFence {
    /// Fences writes for `subject` through `store`. The fence check reads no clock.
    #[must_use]
    pub fn new<C: Clock>(
        store: PostgresErasureStore<C>,
        subject: impl Into<String>,
        authenticated_at: Option<Timestamp>,
    ) -> Self {
        Self {
            store: store.with_clock(SystemClock),
            subject: subject.into(),
            authenticated_at,
        }
    }

    #[cfg(feature = "activity")]
    pub(crate) fn subject(&self) -> &str {
        &self.subject
    }

    #[cfg(feature = "activity")]
    pub(crate) async fn begin(&self) -> Result<Transaction<'static, Postgres>, ErasureError> {
        self.store
            .begin_guarded_write(&self.subject, self.authenticated_at)
            .await
    }

    #[cfg(feature = "activity")]
    pub(crate) async fn begin_unguarded(
        &self,
    ) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        self.store.begin_unguarded().await
    }

    #[cfg(feature = "activity")]
    pub(crate) async fn admits(&self, connection: &mut PgConnection) -> Result<bool, ErasureError> {
        self.store
            .lock_and_admit(connection, &self.subject, self.authenticated_at)
            .await
    }

    async fn try_begin(&self) -> Result<Option<Transaction<'static, Postgres>>, ErasureError> {
        self.store
            .try_begin_guarded_write(&self.subject, self.authenticated_at)
            .await
    }
}

#[derive(Clone)]
enum Scope {
    Fenced {
        fence: WriteFence,
        writes: ScopedWrites,
    },
    System,
}

tokio::task_local! {
    static CURRENT_SCOPE: Scope;
}

fn current() -> Option<Scope> {
    CURRENT_SCOPE.try_with(Clone::clone).ok()
}

/// Runs `future` with `fence` as the fence for [`begin_fenced_write`], also inside
/// [`with_system_writes`].
///
/// The scope belongs to the task. A fenced write of a future that the request spawns on another
/// task fails with [`ErasureError::NoWriteFence`], so give that future a scope of its own.
pub fn with_write_fence<F: Future>(
    fence: WriteFence,
    future: F,
) -> impl Future<Output = F::Output> {
    let scope = Scope::Fenced {
        fence,
        writes: ScopedWrites::default(),
    };
    CURRENT_SCOPE.scope(scope, future)
}

/// Runs `future` with plain transactions from [`begin_fenced_write`], for code without an account
/// session such as a job, a seed, a call from a peer server or a repository test.
///
/// Inside [`with_write_fence`] it changes nothing and the fence stays. Never wrap a session route
/// in it: a route outside the fence then writes for an erased account.
///
/// The scope belongs to the task, as the one of [`with_write_fence`] does.
pub async fn with_system_writes<F: Future>(future: F) -> F::Output {
    let scope = current().unwrap_or(Scope::System);
    CURRENT_SCOPE.scope(scope, future).await
}

/// Records a transaction that holds the subject lock for the current request.
pub(crate) fn record_in_scope(backend: i32, started: jiff_sqlx::Timestamp) {
    if let Some(Scope::Fenced { writes, .. }) = current() {
        writes.record(backend, started);
    }
}

/// Begins a write transaction. Inside [`with_write_fence`] it holds the subject lock and
/// passed the fence, as [`PostgresErasureStore::begin_guarded_write`] does, and it runs on the
/// pool of that store. Inside [`with_system_writes`] it is a plain transaction on `pool`. Outside
/// both it fails before any statement runs.
///
/// Open one at a time. The lock belongs to the transaction, so a second fenced write of the same
/// request waits until the first one ends. A request that awaits the second while it holds the
/// first waits for itself, until PostgreSQL stops it at `lock_timeout`, and a warning names that
/// case. Commit the first one before, or pass its connection on. Functions of other baukit crates
/// that open their own transaction through this one say so in their docs.
///
/// # Errors
///
/// [`ErasureError::NoWriteFence`] outside both scopes, [`ErasureError::ProfileErased`] when the
/// scoped session is fenced, [`ErasureError::HashKeys`] when the hash keys do not load, and
/// [`ErasureError::Database`] when the transaction, lock or fence query fails.
pub async fn begin_fenced_write(
    pool: &PgPool,
) -> Result<Transaction<'static, Postgres>, ErasureError> {
    match current() {
        Some(Scope::Fenced { fence, writes }) => {
            fence
                .store
                .begin_with_warning(&fence.subject, fence.authenticated_at, &writes)
                .await
        }
        Some(Scope::System) => Ok(pool.begin().await?),
        None => Err(ErasureError::NoWriteFence),
    }
}

/// [`begin_fenced_write`] that never waits for the subject lock. `None` means that another
/// transaction holds it, which can be an open write of the same request.
///
/// Use it for a row the product can do without, such as a cache entry that a read stores while its
/// caller holds a transaction.
///
/// # Errors
///
/// As [`begin_fenced_write`].
pub async fn try_begin_fenced_write(
    pool: &PgPool,
) -> Result<Option<Transaction<'static, Postgres>>, ErasureError> {
    match current() {
        Some(Scope::Fenced { fence, .. }) => fence.try_begin().await,
        Some(Scope::System) => Ok(Some(pool.begin().await?)),
        None => Err(ErasureError::NoWriteFence),
    }
}

/// [`try_begin_fenced_write`] that uses `fallback` outside [`with_write_fence`] and inside
/// [`with_system_writes`], for a write whose subject is known without a session. With no login
/// time, `fallback` refuses every subject that an erasure ever fenced.
///
/// # Errors
///
/// As [`begin_fenced_write`], but never [`ErasureError::NoWriteFence`].
pub async fn try_begin_fenced_write_or(
    fallback: &WriteFence,
) -> Result<Option<Transaction<'static, Postgres>>, ErasureError> {
    match current() {
        Some(Scope::Fenced { fence, .. }) => fence.try_begin().await,
        Some(Scope::System) | None => fallback.try_begin().await,
    }
}
