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
//! `SyncPullTrace.project` splits on.
//!
//! `WriteOne`, `WriteSameRev` and `Purge` are committed to the database. They
//! go through [`SyncTrace::committed_write`] and the purge's `committed`
//! step, so moving them into the committing statement is a change in one
//! place.

use std::{
    future::Future,
    num::{NonZeroU32, NonZeroUsize},
};

use jiff::Timestamp;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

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
    pub async fn open_pull_window(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        owner_id: Uuid,
        after: PullCursor,
        pass_horizon: Option<i64>,
        isolation: PullIsolation,
    ) -> Result<PullWindow, PullGuardError> {
        let window = open_pull_window(transaction, owner_id, after, pass_horizon).await;
        self.0.begin(owner_id, isolation, &window).await;
        window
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
        self.0.finish_pull(owner_id, window, *next, more)
    }

    /// A write transaction stamped `rows` with `revision` and committed:
    /// `WriteOne` for one row, `WriteSameRev` for two live rows.
    pub fn committed_write(
        &self,
        owner_id: Uuid,
        revision: i64,
        rows: &[TracedRow],
    ) -> impl Future<Output = ()> + Send {
        self.0.write(owner_id, revision, rows)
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
        purge_tombstones_with(pool, tables, cutoff, limit, &self.0).await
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

    use super::{
        PullCursor, PullGuardError, PullIsolation, PullWindow, PurgedRow, SyncTraceError, TracedRow,
    };

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Tracer;

    /// Without the feature a batch reads no horizons.
    pub(crate) struct Horizons;

    impl Tracer {
        pub(crate) const fn none() -> Self {
            Self
        }

        pub(crate) const fn from_env(_process: &str) -> Result<Self, SyncTraceError> {
            Ok(Self)
        }

        pub(crate) fn finish(&self) -> impl Future<Output = Result<(), SyncTraceError>> + Send {
            ready(Ok(()))
        }

        pub(crate) fn begin(
            &self,
            _owner: Uuid,
            _isolation: PullIsolation,
            _window: &Result<PullWindow, PullGuardError>,
        ) -> impl Future<Output = ()> + Send {
            ready(())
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

        pub(crate) fn write(
            &self,
            _owner: Uuid,
            _revision: i64,
            _rows: &[TracedRow],
        ) -> impl Future<Output = ()> + Send {
            ready(())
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

    use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _};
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
    pub(crate) struct Tracer(Option<Arc<Inner>>);

    #[derive(Debug)]
    struct Inner {
        sink: SelectedTraceSink,
        state: Mutex<State>,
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

    impl Tracer {
        pub(crate) const fn none() -> Self {
            Self(None)
        }

        pub(crate) fn from_env(process: &str) -> Result<Self, SyncTraceError> {
            let run = TraceRun::new(process, 0)
                .map_err(|_| SyncTraceError::Process(process.to_owned()))?;
            Ok(Self::from_sink(SelectedTraceSink::from_env(run)))
        }

        pub(crate) fn from_sink(sink: SelectedTraceSink) -> Self {
            Self(Some(Arc::new(Inner {
                sink,
                state: Mutex::new(State::default()),
            })))
        }

        pub(crate) async fn finish(&self) -> Result<(), SyncTraceError> {
            let Some(inner) = &self.0 else { return Ok(()) };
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
            let inner = self.0.as_ref()?;
            let mut state = lock(&inner.state).ok()?;
            let State { owners, error } = &mut *state;
            let rows = owners.entry(owner).or_default();
            if rows.stopped {
                return None;
            }
            match number(rows) {
                Ok(value) => Some((&inner.sink, value)),
                Err(problem) => {
                    tracing::error!(%owner, %problem, "SyncPull trace stopped for the owner");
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
                lines::begin(sink, owner, isolation, hi).await;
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
                lines::read_table(sink, owner, model_table, limit, &read).await;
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
                lines::finish(sink, owner, next.revision, cursor_row, pass).await;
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

        pub(crate) async fn horizons(
            &self,
            transaction: &mut Transaction<'_, Postgres>,
            purged: &[PurgedRow],
        ) -> Result<Horizons, sqlx::Error> {
            let mut horizons = Horizons::new();
            if self.0.is_none() {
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
        fn seen(&self, owner: Uuid) -> bool {
            self.0.as_ref().is_some_and(|inner| {
                lock(&inner.state).is_ok_and(|state| state.owners.contains_key(&owner))
            })
        }
    }

    fn lock(state: &Mutex<State>) -> Result<MutexGuard<'_, State>, SyncTraceError> {
        state
            .lock()
            .map_err(|_| SyncTraceError::Output("trace state lock poisoned".to_owned()))
    }
}

/// One trace line per model step, shared by [`SyncTrace`] and the driver.
#[cfg(feature = "trace-validation")]
mod lines {
    use baukit_trace::{TraceSink, trace_event};
    use uuid::Uuid;

    use super::PullIsolation;

    const MODEL: &str = "SyncPull";
    /// `NoPass` in `SyncPull.tla`: the page returned no `horizonRevision`.
    const NO_PASS: i64 = -1;

    /// The model's table, 1 or 2, of a table index.
    pub(super) fn model_table(table: usize) -> Result<i64, String> {
        match table {
            0 => Ok(1),
            1 => Ok(2),
            _ => Err(format!("table index {table}: the model has two tables")),
        }
    }

    const fn isolation_name(isolation: PullIsolation) -> &'static str {
        match isolation {
            PullIsolation::ReadCommitted => "RC",
            PullIsolation::RepeatableRead => "RR",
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
                trace_event!(sink, model: MODEL, node: "writer", event: "WriteOne",
                    args: { live: *live, owner: owner, row: *row, table: *table },
                    state: { counter: counter });
            }
            [(row1, table1, true), (row2, table2, true)] => {
                trace_event!(sink, model: MODEL, node: "writer", event: "WriteSameRev",
                    args: { owner: owner, row1: *row1, row2: *row2, table1: *table1, table2: *table2 },
                    state: { counter: counter });
            }
            _ => {
                tracing::error!(%owner, rows = rows.len(), "SyncPull has no write of these rows");
            }
        }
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
        for row in earlier {
            trace_event!(sink, model: MODEL, node: "purger", event: "Purge",
                args: { owner: owner.as_str(), row: *row }, state: {});
        }
        trace_event!(sink, model: MODEL, node: "purger", event: "Purge",
            args: { owner: owner.as_str(), row: *last }, state: { horizon: horizon });
    }

    /// `hi` is `None` when the guard answered `resync_required`.
    pub(super) async fn begin<S: TraceSink + Sync>(
        sink: &S,
        owner: Uuid,
        isolation: PullIsolation,
        hi: Option<i64>,
    ) {
        let (owner, isolation) = (owner.to_string(), isolation_name(isolation));
        match hi {
            Some(hi) => {
                trace_event!(sink, model: MODEL, node: "client", event: "Begin",
                    args: { isolation: isolation, owner: owner, resync: false },
                    state: { hi: hi });
            }
            None => {
                trace_event!(sink, model: MODEL, node: "client", event: "Begin",
                    args: { isolation: isolation, owner: owner, resync: true }, state: {});
            }
        }
    }

    /// Each row is `(row, rev, live)`, in key order.
    pub(super) async fn read_table<S: TraceSink + Sync>(
        sink: &S,
        owner: Uuid,
        table: i64,
        limit: i64,
        rows: &[(i64, i64, bool)],
    ) {
        let owner = owner.to_string();
        let count = i64::try_from(rows.len()).unwrap_or(i64::MAX);
        trace_event!(sink, model: MODEL, node: "client", event: "ReadTable",
            args: { limit: limit, owner: &owner, rows: count, table: table }, state: {});
        for &(number, rev, live) in rows {
            trace_event!(sink, model: MODEL, node: "client", event: "ReadRow",
                args: { owner: &owner, row: number, table: table },
                state: { live: live, rev: rev });
        }
    }

    /// `cursor_row` is `None` for a drained page.
    pub(super) async fn finish<S: TraceSink + Sync>(
        sink: &S,
        owner: Uuid,
        cursor_rev: i64,
        cursor_row: Option<i64>,
        pass: Option<i64>,
    ) {
        let (owner, pass) = (owner.to_string(), pass.unwrap_or(NO_PASS));
        match cursor_row {
            Some(cursor_row) => {
                trace_event!(sink, model: MODEL, node: "client", event: "Finish",
                    args: { drained: false, owner: owner },
                    state: { cursor_rev: cursor_rev, cursor_row: cursor_row, pass: pass });
            }
            None => {
                trace_event!(sink, model: MODEL, node: "client", event: "Finish",
                    args: { drained: true, owner: owner },
                    state: { cursor_rev: cursor_rev, pass: pass });
            }
        }
    }
}
