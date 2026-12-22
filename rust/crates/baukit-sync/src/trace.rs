//! SyncPull trace events (`models/SyncPull`).
//!
//! A pull's steps are split between this crate and the product: the crate
//! opens the window, merges pages and purges tombstones, the product writes
//! rows and queries its tables. [`SyncTrace`] wraps the crate's steps and
//! takes the product's as calls, and every line goes through one mapping in
//! this file. `tests/pull_trace.rs` drives the same calls. Without the
//! `trace-validation` feature every method only runs the wrapped step.
//!
//! The model numbers rows in id order and gives each of its two tables one
//! parity. The trace numbers an owner's rows in the order this process first
//! sees them, so ids must arrive in increasing order (UUIDv7 ids written by one
//! process do). A new id below one already numbered, a third table, or more
//! than 511 rows per owner stops that owner's lines and is returned by
//! [`SyncTrace::finish`]. Every line carries the owner in `args.owner`, which
//! `SyncPullTrace.project` splits on. A trace made with
//! [`SyncTrace::for_client`] also names the pulling device in `args.client` on
//! `Begin`, `ReadTable`, `ReadRow`, `Finish` and `Abort`. The projection gives each
//! device its own part with the owner's writes and purges, so two devices of
//! one owner check as two clients of the model's one-client view.
//!
//! `WriteOne`, `WriteSameRev` and `Purge` are committed to the database. They
//! go through [`SyncTrace::committed_write`] and the purge's `committed`
//! step, so moving them into the committing statement is a change in one
//! place.

use std::{
    future::Future,
    num::{NonZeroU32, NonZeroUsize},
};

use baukit_core::savepoint::require_open_transaction;
use jiff::Timestamp;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

#[cfg(feature = "trace-validation")]
use crate::pull::{lock_pull_guard, pull_window, read_counter};
use crate::{
    pull::{PullCursor, PullWindow, open_pull_window},
    purge::{
        Candidate as PurgedRow, PullGuardError, PurgeError, PurgedTable, TombstoneTable,
        purge_tombstones_with,
    },
};

/// The isolation level a pull transaction runs at.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PullIsolation {
    /// `READ COMMITTED`.
    ReadCommitted,
    /// `REPEATABLE READ`.
    RepeatableRead,
}

/// One row as a trace line names it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TracedRow {
    /// Index of the row's table, 0 or 1. The model has two tables.
    pub table: usize,
    /// The row's id.
    pub id: Uuid,
    /// `false` for a tombstone.
    pub live: bool,
}

/// Why the trace stopped logging an owner.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SyncTraceError {
    /// The trace process name is not ASCII letters, digits, `_` and `-`.
    #[error("invalid trace process name {0:?}")]
    Process(String),
    /// A step the model has no action for, or a row it cannot number.
    #[error("owner {owner}: {problem}")]
    Unmodeled {
        /// The owner whose lines stopped.
        owner: Uuid,
        /// What the model cannot express.
        problem: String,
    },
    /// The trace file could not be written.
    #[error("trace output failed: {0}")]
    Output(String),
}

/// The SyncPull trace output of one process.
///
/// Without the `trace-validation` feature it is empty and its methods only run
/// the step they wrap.
#[derive(Clone, Debug, Default)]
pub struct SyncTrace(imp::Tracer);

impl SyncTrace {
    /// A trace that writes nothing.
    #[must_use]
    pub const fn disabled() -> Self {
        Self(imp::Tracer::none())
    }

    /// With the `trace-validation` feature and `BAUKIT_TRACE_DIR` set, writes
    /// `<dir>/SyncPull/<process>-0.ndjson`. Name each process uniquely, because
    /// processes share the directory. Otherwise the trace writes nothing.
    ///
    /// # Errors
    /// [`SyncTraceError::Process`] when the feature is on and `process` is not
    /// ASCII letters, digits, `_` and `-`.
    pub fn from_env(process: &str) -> Result<Self, SyncTraceError> {
        imp::Tracer::from_env(process).map(Self)
    }

    /// A trace that writes to `sink`.
    #[cfg(feature = "trace-validation")]
    #[must_use]
    pub fn from_sink(sink: baukit_trace::SelectedTraceSink) -> Self {
        Self(imp::Tracer::from_sink(sink))
    }

    /// The same output, with every pull line naming `client`, the device that
    /// pulls. Writes and purges stay shared by all of the owner's devices.
    #[must_use]
    pub fn for_client(&self, client: &str) -> Self {
        Self(self.0.for_client(client))
    }

    /// The first problem since the trace was created.
    ///
    /// # Errors
    /// The first [`SyncTraceError`] that stopped an owner's lines or the output.
    pub fn finish(&self) -> impl Future<Output = Result<(), SyncTraceError>> + Send {
        self.0.finish()
    }

    /// [`open_pull_window`], logged as `Begin`. A cursor the guard turns into
    /// `resync_required` logs `Begin` with `resync`.
    ///
    /// # Errors
    /// Whatever [`open_pull_window`] returns.
    ///
    /// A trace build orders `Begin` against [`Self::commit_write`] with an
    /// in-process lock, because the counter `UPDATE` does not conflict with the
    /// guard's `FOR KEY SHARE`. Under `READ COMMITTED` the guard locks first,
    /// outside that lock, so a pull waiting on an erasure or a purge never
    /// holds it; `hi` is then read again under it without a row lock. Under
    /// `REPEATABLE READ` the guard statement takes the snapshot `hi` comes
    /// from, so the whole guard runs under the lock.
    pub async fn open_pull_window(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        owner_id: Uuid,
        after: PullCursor,
        pass_horizon: Option<i64>,
        isolation: PullIsolation,
    ) -> Result<PullWindow, PullGuardError> {
        let window = self
            .traced_pull_window(transaction, owner_id, after, pass_horizon, isolation)
            .await;
        protocol::begin(isolation, &window);
        window
    }

    #[cfg(feature = "trace-validation")]
    async fn traced_pull_window(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        owner_id: Uuid,
        after: PullCursor,
        pass_horizon: Option<i64>,
        isolation: PullIsolation,
    ) -> Result<PullWindow, PullGuardError> {
        if !self.0.enabled() {
            return open_pull_window(transaction, owner_id, after, pass_horizon).await;
        }
        match isolation {
            PullIsolation::RepeatableRead => {
                let _order = self.0.order().await;
                let window = open_pull_window(transaction, owner_id, after, pass_horizon).await;
                self.0.begin(owner_id, isolation, &window).await;
                window
            }
            PullIsolation::ReadCommitted => {
                let horizon = lock_pull_guard(transaction, owner_id, after).await?;
                let _order = self.0.order().await;
                let hi = read_counter(transaction, owner_id).await?;
                let window = pull_window(after, pass_horizon, hi, horizon);
                self.0.begin(owner_id, isolation, &window).await;
                window
            }
        }
    }

    #[cfg(not(feature = "trace-validation"))]
    async fn traced_pull_window(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        owner_id: Uuid,
        after: PullCursor,
        pass_horizon: Option<i64>,
        _isolation: PullIsolation,
    ) -> Result<PullWindow, PullGuardError> {
        open_pull_window(transaction, owner_id, after, pass_horizon).await
    }

    /// Commits a write transaction that stamped `rows` with `revision`, then logs
    /// it like [`Self::committed_write`]. A trace build holds the lock
    /// [`Self::open_pull_window`] takes for `Begin` across the commit and the
    /// line, and nothing waits on a row lock while holding it: a commit does
    /// not, and a pull reads `hi` under it without one.
    ///
    /// # Errors
    /// The database error of an aborted transaction, a protocol error for one that the product's
    /// writes ended through sqlx, or whatever the commit returns. Nothing is logged then.
    /// `ROLLBACK` sent as SQL text stays unnoticed, see
    /// [`require_open_transaction`].
    pub async fn commit_write(
        &self,
        mut transaction: Transaction<'_, Postgres>,
        owner_id: Uuid,
        revision: i64,
        rows: &[TracedRow],
    ) -> Result<(), sqlx::Error> {
        require_open_transaction(&mut transaction).await?;
        let _order = self.0.order().await;
        transaction.commit().await?;
        protocol::write(rows);
        self.0.write(owner_id, revision, rows).await;
        Ok(())
    }

    /// One windowed table query with `LIMIT limit` returned `rows`, each with
    /// its revision, in key order: `ReadTable` with the row count, then one
    /// `ReadRow` per row.
    pub fn table_read(
        &self,
        owner_id: Uuid,
        table: usize,
        limit: NonZeroUsize,
        rows: &[(TracedRow, i64)],
    ) -> impl Future<Output = ()> + Send {
        protocol::read_table(table, limit, rows.len());
        self.0.read(owner_id, table, limit, rows)
    }

    /// The pull committed and served a page ending at `next`: `Finish`.
    pub fn page_served(
        &self,
        owner_id: Uuid,
        window: &PullWindow,
        next: &PullCursor,
        more: bool,
    ) -> impl Future<Output = ()> + Send {
        protocol::finish(more);
        self.0.finish_pull(owner_id, window, *next, more)
    }

    /// A pull whose window [`Self::open_pull_window`] opened failed before
    /// [`Self::page_served`] and serves nothing: `Abort`. Call it before the
    /// transaction rolls back, so the line comes before any purge or erasure
    /// that waited for the pull.
    pub fn pull_failed(&self, owner_id: Uuid) -> impl Future<Output = ()> + Send {
        protocol::abort();
        self.0.abort_pull(owner_id)
    }

    /// A write transaction stamped `rows` with `revision` and committed:
    /// `WriteOne` for one row, `WriteSameRev` for two live rows.
    pub fn committed_write(
        &self,
        owner_id: Uuid,
        revision: i64,
        rows: &[TracedRow],
    ) -> impl Future<Output = ()> + Send {
        protocol::write(rows);
        self.0.write(owner_id, revision, rows)
    }

    /// The owner's account erasure deleted every row and raised its counter and
    /// purge horizon to `revision`: `Erase`. Call it inside the erasure
    /// transaction, after it locked the owner's `sync_revisions` row
    /// `FOR UPDATE`, so the line falls between the pulls that lock waited for
    /// and the pulls that wait for it.
    pub fn erased(&self, owner_id: Uuid, revision: i64) -> impl Future<Output = ()> + Send {
        protocol::erase();
        self.0.erase(owner_id, revision)
    }

    /// [`crate::purge::purge_tombstones`], logged as one `Purge` per removed
    /// tombstone after each batch commits, with the owner's horizon on its
    /// last line of the batch.
    ///
    /// # Errors
    /// Whatever [`crate::purge::purge_tombstones`] returns.
    pub async fn purge_tombstones(
        &self,
        pool: &PgPool,
        tables: &[TombstoneTable],
        cutoff: Timestamp,
        limit: NonZeroU32,
    ) -> Result<Vec<PurgedTable>, PurgeError> {
        let purged = purge_tombstones_with(pool, tables, cutoff, limit, &self.0).await?;
        protocol::purge(purged.iter().map(|table| table.deleted).sum());
        Ok(purged)
    }
}

/// The always-on half of every SyncPull step: one `baukit::protocol` span
/// event with enum states and counts, never an owner, client or row id.
mod protocol {
    use std::num::NonZeroUsize;

    use baukit_trace::protocol_event;

    use super::{PullGuardError, PullIsolation, PullWindow, TracedRow};

    const MODEL: &str = "SyncPull";

    pub(super) const fn isolation_name(isolation: PullIsolation) -> &'static str {
        match isolation {
            PullIsolation::ReadCommitted => "RC",
            PullIsolation::RepeatableRead => "RR",
        }
    }

    /// A guard that failed on its database logs nothing: no model step ran.
    pub(super) fn begin(isolation: PullIsolation, window: &Result<PullWindow, PullGuardError>) {
        let resync = match window {
            Ok(_) => false,
            Err(PullGuardError::Cursor(_)) => true,
            Err(PullGuardError::Database(_)) => return,
        };
        protocol_event!(MODEL, "client", "Begin", {
            isolation: isolation_name(isolation),
            resync: resync,
        });
    }

    pub(super) fn read_table(table: usize, limit: NonZeroUsize, rows: usize) {
        protocol_event!(MODEL, "client", "ReadTable", {
            limit: limit.get(),
            rows: rows,
            table: table,
        });
    }

    pub(super) fn finish(more: bool) {
        protocol_event!(MODEL, "client", "Finish", { more: more });
    }

    pub(super) fn abort() {
        protocol_event!(MODEL, "client", "Abort");
    }

    /// The model writes one row, or two live rows at one revision.
    pub(super) fn write(rows: &[TracedRow]) {
        match rows {
            [_] => protocol_event!(MODEL, "writer", "WriteOne"),
            [first, second] if first.live && second.live => {
                protocol_event!(MODEL, "writer", "WriteSameRev");
            }
            _ => {}
        }
    }

    pub(super) fn erase() {
        protocol_event!(MODEL, "eraser", "Erase");
    }

    pub(super) fn purge(count: u64) {
        if count > 0 {
            protocol_event!(MODEL, "purger", "Purge", { count: count });
        }
    }
}

pub(crate) use imp::Tracer;

#[cfg(not(feature = "trace-validation"))]
mod imp {
    use std::{
        future::{Future, ready},
        num::NonZeroUsize,
    };

    use sqlx::{Postgres, Transaction};
    use uuid::Uuid;

    use super::{PullCursor, PullWindow, PurgedRow, SyncTraceError, TracedRow};

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Tracer;

    /// Without the feature nothing orders a pull against a write.
    pub(crate) struct Order<'a>(std::marker::PhantomData<&'a ()>);

    /// Without the feature a batch reads no horizons.
    pub(crate) struct Horizons;

    impl Tracer {
        pub(crate) const fn none() -> Self {
            Self
        }

        pub(crate) const fn from_env(_process: &str) -> Result<Self, SyncTraceError> {
            Ok(Self)
        }

        pub(crate) const fn for_client(&self, _client: &str) -> Self {
            Self
        }

        pub(crate) fn finish(&self) -> impl Future<Output = Result<(), SyncTraceError>> + Send {
            ready(Ok(()))
        }

        pub(crate) fn read(
            &self,
            _owner: Uuid,
            _table: usize,
            _limit: NonZeroUsize,
            _rows: &[(TracedRow, i64)],
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(crate) fn finish_pull(
            &self,
            _owner: Uuid,
            _window: &PullWindow,
            _next: PullCursor,
            _more: bool,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(crate) fn abort_pull(&self, _owner: Uuid) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(crate) fn write(
            &self,
            _owner: Uuid,
            _revision: i64,
            _rows: &[TracedRow],
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(crate) fn erase(
            &self,
            _owner: Uuid,
            _revision: i64,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(crate) fn order(&self) -> impl Future<Output = Order<'_>> + Send {
            ready(Order(std::marker::PhantomData))
        }

        pub(crate) fn horizons(
            &self,
            _transaction: &mut Transaction<'_, Postgres>,
            _purged: &[PurgedRow],
        ) -> impl Future<Output = Result<Horizons, sqlx::Error>> + Send {
            ready(Ok(Horizons))
        }

        pub(crate) fn committed(
            &self,
            _purged: &[PurgedRow],
            _horizons: Horizons,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }
    }
}

#[cfg(feature = "trace-validation")]
mod imp {
    use std::{
        collections::{BTreeMap, HashMap},
        num::NonZeroUsize,
        sync::{Arc, Mutex, MutexGuard},
    };

    use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, report_lost_events};
    use sqlx::{Postgres, Transaction};
    use uuid::Uuid;

    use super::{
        PullCursor, PullGuardError, PullIsolation, PullWindow, PurgedRow, SyncTraceError,
        TracedRow, lines,
    };
    use crate::{horizon::PullCursorError, purge::purge_horizon};

    /// `RowBound` in `SyncPullTrace.tla`.
    const ROW_BOUND: i64 = 512;

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Tracer {
        inner: Option<Arc<Inner>>,
        client: Option<Arc<str>>,
    }

    #[derive(Debug)]
    struct Inner {
        sink: SelectedTraceSink,
        state: Mutex<State>,
        /// Held across a pull's guard and `Begin`, and a write's commit and line.
        order: tokio::sync::Mutex<()>,
    }

    #[derive(Debug, Default)]
    struct State {
        owners: HashMap<Uuid, Rows>,
        error: Option<SyncTraceError>,
    }

    /// An owner's row numbers.
    #[derive(Debug, Default)]
    struct Rows {
        numbers: HashMap<Uuid, i64>,
        highest: Option<(Uuid, i64)>,
        stopped: bool,
    }

    impl Rows {
        /// The row's number, numbering a new id above every numbered one with
        /// the parity of its table (`TraceTableOf`).
        fn number(&mut self, row: &TracedRow) -> Result<i64, String> {
            if let Some(number) = self.numbers.get(&row.id) {
                return Ok(*number);
            }
            let table = lines::model_table(row.table)?;
            let (above, last) = self.highest.unwrap_or((Uuid::nil(), 0));
            if row.id < above {
                return Err(format!(
                    "row {} arrived after the higher id {above}",
                    row.id
                ));
            }
            let mut next = last + 1;
            if (next % 2) + 1 != table {
                next += 1;
            }
            if next >= ROW_BOUND {
                return Err(format!("more rows than RowBound {ROW_BOUND}"));
            }
            self.numbers.insert(row.id, next);
            self.highest = Some((row.id, next));
            Ok(next)
        }

        fn known(&self, id: Uuid) -> Result<i64, String> {
            self.numbers
                .get(&id)
                .copied()
                .ok_or_else(|| format!("row {id} was never written or read"))
        }
    }

    pub(crate) type Horizons = BTreeMap<Uuid, i64>;

    pub(crate) struct Order<'a> {
        _guard: Option<tokio::sync::MutexGuard<'a, ()>>,
    }

    impl Tracer {
        pub(crate) const fn none() -> Self {
            Self {
                inner: None,
                client: None,
            }
        }

        pub(crate) fn for_client(&self, client: &str) -> Self {
            Self {
                inner: self.inner.clone(),
                client: Some(Arc::from(client)),
            }
        }

        pub(crate) fn from_env(process: &str) -> Result<Self, SyncTraceError> {
            let run = TraceRun::new(process, 0)
                .map_err(|_| SyncTraceError::Process(process.to_owned()))?;
            Ok(Self::from_sink(SelectedTraceSink::from_env(run)))
        }

        pub(crate) fn from_sink(sink: SelectedTraceSink) -> Self {
            Self {
                inner: Some(Arc::new(Inner {
                    sink,
                    state: Mutex::new(State::default()),
                    order: tokio::sync::Mutex::new(()),
                })),
                client: None,
            }
        }

        pub(crate) async fn finish(&self) -> Result<(), SyncTraceError> {
            let Some(inner) = &self.inner else {
                return Ok(());
            };
            inner
                .sink
                .finish()
                .await
                .map_err(|error| SyncTraceError::Output(error.to_string()))?;
            let mut state = lock(&inner.state)?;
            state.error.take().map_or(Ok(()), Err)
        }

        /// Runs `number` on the owner's rows. `None` when tracing is off, the
        /// owner stopped, or numbering failed, which stops the owner.
        fn numbered<T>(
            &self,
            owner: Uuid,
            number: impl FnOnce(&mut Rows) -> Result<T, String>,
        ) -> Option<(&SelectedTraceSink, T)> {
            let inner = self.inner.as_ref()?;
            let mut state = lock(&inner.state).ok()?;
            let State { owners, error } = &mut *state;
            let rows = owners.entry(owner).or_default();
            if rows.stopped {
                return None;
            }
            match number(rows) {
                Ok(value) => Some((&inner.sink, value)),
                Err(problem) => {
                    report_lost_events(format_args!(
                        "SyncPull stopped for owner {owner}: {problem}"
                    ));
                    *rows = Rows {
                        stopped: true,
                        ..Rows::default()
                    };
                    if error.is_none() {
                        *error = Some(SyncTraceError::Unmodeled { owner, problem });
                    }
                    None
                }
            }
        }

        pub(crate) async fn begin(
            &self,
            owner: Uuid,
            isolation: PullIsolation,
            window: &Result<PullWindow, PullGuardError>,
        ) {
            let hi = match window {
                Ok(window) => Some(window.hi),
                Err(PullGuardError::Cursor(PullCursorError::ResyncRequired { .. })) => None,
                Err(_) => return,
            };
            if let Some((sink, ())) = self.numbered(owner, |_| Ok(())) {
                lines::begin(sink, self.puller(owner), isolation, hi).await;
            }
        }

        pub(crate) async fn read(
            &self,
            owner: Uuid,
            table: usize,
            limit: NonZeroUsize,
            read: &[(TracedRow, i64)],
        ) {
            let numbered = self.numbered(owner, |rows| {
                let model_table = lines::model_table(table)?;
                let limit = i64::try_from(limit.get()).map_err(|error| error.to_string())?;
                let read = read
                    .iter()
                    .map(|(row, revision)| {
                        rows.number(row).map(|number| (number, *revision, row.live))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok((model_table, limit, read))
            });
            if let Some((sink, (model_table, limit, read))) = numbered {
                lines::read_table(sink, self.puller(owner), model_table, limit, &read).await;
            }
        }

        pub(crate) async fn finish_pull(
            &self,
            owner: Uuid,
            window: &PullWindow,
            next: PullCursor,
            more: bool,
        ) {
            let numbered =
                self.numbered(owner, |rows| more.then(|| rows.known(next.id)).transpose());
            if let Some((sink, cursor_row)) = numbered {
                let pass = window.pass_horizon(&next);
                lines::finish(sink, self.puller(owner), next.revision, cursor_row, pass).await;
            }
        }

        pub(crate) async fn abort_pull(&self, owner: Uuid) {
            if let Some((sink, ())) = self.numbered(owner, |_| Ok(())) {
                lines::abort(sink, self.puller(owner)).await;
            }
        }

        pub(crate) async fn write(&self, owner: Uuid, revision: i64, rows: &[TracedRow]) {
            let numbered = self.numbered(owner, |numbers| {
                let mut sorted = rows.to_vec();
                sorted.sort_by_key(|row| row.id);
                let mut numbered = Vec::with_capacity(sorted.len());
                for row in &sorted {
                    numbered.push((
                        numbers.number(row)?,
                        lines::model_table(row.table)?,
                        row.live,
                    ));
                }
                Ok(numbered)
            });
            if let Some((sink, numbered)) = numbered {
                lines::write(sink, owner, revision, &numbered).await;
            }
        }

        pub(crate) const fn enabled(&self) -> bool {
            self.inner.is_some()
        }

        /// Holds nothing when tracing is off.
        pub(crate) async fn order(&self) -> Order<'_> {
            match &self.inner {
                Some(inner) => Order {
                    _guard: Some(inner.order.lock().await),
                },
                None => Order { _guard: None },
            }
        }

        /// Owners this trace never wrote or read belong to another process
        /// and are skipped.
        pub(crate) async fn erase(&self, owner: Uuid, revision: i64) {
            if !self.seen(owner) {
                return;
            }
            if let Some((sink, ())) = self.numbered(owner, |_| Ok(())) {
                lines::erase(sink, owner, revision).await;
            }
        }

        pub(crate) async fn horizons(
            &self,
            transaction: &mut Transaction<'_, Postgres>,
            purged: &[PurgedRow],
        ) -> Result<Horizons, sqlx::Error> {
            let mut horizons = Horizons::new();
            if self.inner.is_none() {
                return Ok(horizons);
            }
            for row in purged {
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    horizons.entry(row.owner_id)
                {
                    let horizon = purge_horizon(transaction, row.owner_id).await?;
                    entry.insert(horizon.unwrap_or(0));
                }
            }
            Ok(horizons)
        }

        /// One purge batch committed. Owners this trace never wrote or read
        /// belong to another process and are skipped.
        pub(crate) async fn committed(&self, purged: &[PurgedRow], horizons: Horizons) {
            for (owner, horizon) in horizons {
                if !self.seen(owner) {
                    continue;
                }
                let mut mine: Vec<PurgedRow> = purged
                    .iter()
                    .filter(|row| row.owner_id == owner)
                    .copied()
                    .collect();
                mine.sort_by_key(|row| (row.revision, row.id));
                let numbered = self.numbered(owner, |rows| {
                    mine.iter()
                        .map(|row| rows.known(row.id))
                        .collect::<Result<Vec<_>, _>>()
                });
                if let Some((sink, numbers)) = numbered {
                    lines::purge(sink, owner, &numbers, horizon).await;
                }
            }
        }
    }

    impl Tracer {
        fn puller(&self, owner: Uuid) -> lines::Puller<'_> {
            lines::Puller {
                owner,
                client: self.client.as_deref(),
            }
        }

        fn seen(&self, owner: Uuid) -> bool {
            self.inner.as_ref().is_some_and(|inner| {
                lock(&inner.state).is_ok_and(|state| state.owners.contains_key(&owner))
            })
        }
    }

    fn lock(state: &Mutex<State>) -> Result<MutexGuard<'_, State>, SyncTraceError> {
        state
            .lock()
            .map_err(|_| "trace state lock poisoned")
            .inspect_err(|problem| report_lost_events(problem))
            .map_err(|problem| SyncTraceError::Output(problem.to_owned()))
    }
}

/// One trace line per model step, shared by [`SyncTrace`] and the driver.
#[cfg(feature = "trace-validation")]
mod lines {
    use baukit_trace::{TraceRecord, TraceSink, report_lost_events};
    use uuid::Uuid;

    use super::{PullIsolation, protocol::isolation_name};

    const MODEL: &str = "SyncPull";
    /// `NoPass` in `SyncPull.tla`: the page returned no `horizonRevision`.
    const NO_PASS: i64 = -1;

    /// The owner a pull line belongs to and the device that pulls, if named.
    pub(super) struct Puller<'a> {
        pub(super) owner: Uuid,
        pub(super) client: Option<&'a str>,
    }

    impl Puller<'_> {
        fn record(&self, event: &str) -> TraceRecord {
            let record =
                TraceRecord::new(MODEL, "client", event).arg("owner", self.owner.to_string());
            match self.client {
                Some(client) => record.arg("client", client),
                None => record,
            }
        }
    }

    /// The model's table, 1 or 2, of a table index.
    pub(super) fn model_table(table: usize) -> Result<i64, String> {
        match table {
            0 => Ok(1),
            1 => Ok(2),
            _ => Err(format!("table index {table}: the model has two tables")),
        }
    }

    /// `rows` are `(row, table, live)` in id order.
    pub(super) async fn write<S: TraceSink + Sync>(
        sink: &S,
        owner: Uuid,
        counter: i64,
        rows: &[(i64, i64, bool)],
    ) {
        let owner = owner.to_string();
        match rows {
            [(row, table, live)] => {
                let record = TraceRecord::new(MODEL, "writer", "WriteOne")
                    .arg("live", *live)
                    .arg("owner", owner)
                    .arg("row", *row)
                    .arg("table", *table)
                    .state("counter", counter);
                sink.emit(record).await;
            }
            [(row1, table1, true), (row2, table2, true)] => {
                let record = TraceRecord::new(MODEL, "writer", "WriteSameRev")
                    .arg("owner", owner)
                    .arg("row1", *row1)
                    .arg("row2", *row2)
                    .arg("table1", *table1)
                    .arg("table2", *table2)
                    .state("counter", counter);
                sink.emit(record).await;
            }
            _ => {
                report_lost_events(format_args!(
                    "SyncPull has no write of {} rows, owner {owner}",
                    rows.len()
                ));
            }
        }
    }

    pub(super) async fn erase<S: TraceSink + Sync>(sink: &S, owner: Uuid, revision: i64) {
        let record = TraceRecord::new(MODEL, "eraser", "Erase")
            .arg("owner", owner.to_string())
            .state("counter", revision)
            .state("horizon", revision);
        sink.emit(record).await;
    }

    /// `rows` in revision order; the horizon goes on the last line.
    pub(super) async fn purge<S: TraceSink + Sync>(
        sink: &S,
        owner: Uuid,
        rows: &[i64],
        horizon: i64,
    ) {
        let owner = owner.to_string();
        let Some((last, earlier)) = rows.split_last() else {
            return;
        };
        let purge = |row: i64| {
            TraceRecord::new(MODEL, "purger", "Purge")
                .arg("owner", owner.as_str())
                .arg("row", row)
        };
        for row in earlier {
            sink.emit(purge(*row)).await;
        }
        sink.emit(purge(*last).state("horizon", horizon)).await;
    }

    /// `hi` is `None` when the guard answered `resync_required`.
    pub(super) async fn begin<S: TraceSink + Sync>(
        sink: &S,
        puller: Puller<'_>,
        isolation: PullIsolation,
        hi: Option<i64>,
    ) {
        let record = puller
            .record("Begin")
            .arg("isolation", isolation_name(isolation))
            .arg("resync", hi.is_none());
        let record = match hi {
            Some(hi) => record.state("hi", hi),
            None => record,
        };
        sink.emit(record).await;
    }

    /// Each row is `(row, rev, live)`, in key order.
    pub(super) async fn read_table<S: TraceSink + Sync>(
        sink: &S,
        puller: Puller<'_>,
        table: i64,
        limit: i64,
        rows: &[(i64, i64, bool)],
    ) {
        let count = i64::try_from(rows.len()).unwrap_or(i64::MAX);
        let record = puller
            .record("ReadTable")
            .arg("limit", limit)
            .arg("rows", count)
            .arg("table", table);
        sink.emit(record).await;
        for &(number, rev, live) in rows {
            let record = puller
                .record("ReadRow")
                .arg("row", number)
                .arg("table", table)
                .state("live", live)
                .state("rev", rev);
            sink.emit(record).await;
        }
    }

    pub(super) async fn abort<S: TraceSink + Sync>(sink: &S, puller: Puller<'_>) {
        sink.emit(puller.record("Abort")).await;
    }

    /// `cursor_row` is `None` for a drained page.
    pub(super) async fn finish<S: TraceSink + Sync>(
        sink: &S,
        puller: Puller<'_>,
        cursor_rev: i64,
        cursor_row: Option<i64>,
        pass: Option<i64>,
    ) {
        let record = puller
            .record("Finish")
            .arg("drained", cursor_row.is_none())
            .state("cursor_rev", cursor_rev)
            .state("pass", pass.unwrap_or(NO_PASS));
        let record = match cursor_row {
            Some(cursor_row) => record.state("cursor_row", cursor_row),
            None => record,
        };
        sink.emit(record).await;
    }
}
