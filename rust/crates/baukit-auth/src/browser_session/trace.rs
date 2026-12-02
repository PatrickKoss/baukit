//! BffSessionFamily trace events (`models/BffSessionFamily`).
//!
//! [`SessionTrace`] is what the service emits through. `lines` is the one
//! mapping from a model step to a trace line; the service and the
//! `trace_tests` driver both call it. Without the `trace-validation` feature
//! every method is a no-op and [`SessionTrace`] holds nothing.
//!
//! The service logs a family only when this process saw its exchange, because
//! the model numbers rows from the family's first one. Rows are numbered in
//! the order the process committed them. Every line carries the family id in
//! `args.family`, which `BffSessionFamilyTrace.project` splits on.
//!
//! `CommitStore`, and `Replay` or `IdpRefresh` when they revoke the family, are
//! committed to the database. They go through [`SessionTrace::committed`] and
//! [`SessionTrace::revoked`], so moving them into the statement that commits
//! them is a change in one place.

use std::future::Future;

use uuid::Uuid;

/// The model's tab for service-side lines. A refresh holds its family's row
/// lock from `Begin` to its last line, so one tab name is enough.
#[cfg(feature = "trace-validation")]
const SERVICE_TAB: &str = "t1";

/// A trace process name that is not ASCII letters, digits, `_` and `-`.
#[derive(Debug, thiserror::Error)]
#[error("invalid trace process name {0:?}")]
pub struct SessionTraceError(String);

/// The BffSessionFamily trace output of one process. Attach it with
/// `BrowserSessionState::with_trace`.
///
/// Without the `trace-validation` feature it is empty and changes nothing.
#[derive(Clone, Debug, Default)]
pub struct SessionTrace(imp::Tracer);

impl SessionTrace {
    /// A trace that writes nothing.
    #[must_use]
    pub const fn disabled() -> Self {
        Self(imp::Tracer::none())
    }

    /// With the `trace-validation` feature and `BAUKIT_TRACE_DIR` set, writes
    /// `<dir>/BffSessionFamily/<process>-0.ndjson`. Name each process uniquely,
    /// because processes share the directory. Otherwise the trace writes
    /// nothing.
    ///
    /// # Errors
    /// [`SessionTraceError`] when the feature is on and `process` is not ASCII
    /// letters, digits, `_` and `-`.
    pub fn from_env(process: &str) -> Result<Self, SessionTraceError> {
        imp::Tracer::from_env(process).map(Self)
    }

    #[cfg(all(test, feature = "trace-validation"))]
    pub(crate) fn from_sink(sink: baukit_trace::SelectedTraceSink) -> Self {
        Self(imp::Tracer::from_sink(sink))
    }

    #[cfg(all(test, feature = "trace-validation"))]
    pub(crate) async fn finish(&self) -> Result<(), baukit_trace::TraceError> {
        self.0.finish().await
    }

    /// Serializes refreshes while a trace is attached, so a commit's line is
    /// written before the next refresh logs `Begin`. Hold the turn for the
    /// whole refresh.
    pub(crate) fn turn(&self) -> impl Future<Output = imp::Turn<'_>> + Send {
        self.0.turn()
    }

    /// `exchange` committed the first row of a new family.
    pub(crate) fn exchanged(&self, family: Uuid, row: Uuid) {
        self.0.first_row(family, row);
    }

    /// A rotation the model has no step for (re-issuing an unused head). The
    /// row is numbered, so the family's next line shows the gap.
    pub(crate) fn unmodeled_rotation(&self, family: Uuid, successor: Uuid) {
        self.0.next_row(family, successor);
    }

    /// `replay` served the successor's grace access token: `Begin`, `Replay`.
    pub(crate) fn grace_replay(
        &self,
        family: Uuid,
        presented: Uuid,
    ) -> impl Future<Output = ()> + Send {
        self.0.replay(family, presented, false)
    }

    /// The IdP rotated the presented token: `Begin`, `IdpRefresh`.
    pub(crate) fn idp_rotated(
        &self,
        family: Uuid,
        presented: Uuid,
    ) -> impl Future<Output = ()> + Send {
        self.0.idp_refresh(family, presented, false)
    }

    /// The family was revoked and that revocation committed. `idp` says
    /// whether the IdP refused the token (`IdpRefresh`) or a rotated cookie
    /// came back after its grace (`Replay`).
    pub(crate) fn revoked(
        &self,
        family: Uuid,
        presented: Uuid,
        idp: bool,
    ) -> impl Future<Output = ()> + Send {
        self.0.revoked(family, presented, idp)
    }

    /// The rotated successor committed: `CommitStore`.
    pub(crate) fn committed(
        &self,
        family: Uuid,
        successor: Uuid,
    ) -> impl Future<Output = ()> + Send {
        self.0.committed(family, successor)
    }
}

#[cfg(not(feature = "trace-validation"))]
mod imp {
    use std::future::{Future, ready};

    use uuid::Uuid;

    use super::SessionTraceError;

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Tracer;

    /// Without the feature there is nothing to serialize.
    pub(crate) type Turn<'a> = std::marker::PhantomData<&'a ()>;

    impl Tracer {
        pub(crate) const fn none() -> Self {
            Self
        }

        pub(crate) const fn from_env(_process: &str) -> Result<Self, SessionTraceError> {
            Ok(Self)
        }

        pub(crate) fn turn(&self) -> impl Future<Output = Turn<'_>> + Send {
            ready(std::marker::PhantomData)
        }

        pub(crate) const fn first_row(&self, _family: Uuid, _row: Uuid) {}

        pub(crate) const fn next_row(&self, _family: Uuid, _row: Uuid) {}

        pub(crate) fn replay(
            &self,
            _family: Uuid,
            _presented: Uuid,
            _logged_out: bool,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(crate) fn idp_refresh(
            &self,
            _family: Uuid,
            _presented: Uuid,
            _logged_out: bool,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(crate) fn revoked(
            &self,
            _family: Uuid,
            _presented: Uuid,
            _idp: bool,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(crate) fn committed(
            &self,
            _family: Uuid,
            _successor: Uuid,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }
    }
}

#[cfg(feature = "trace-validation")]
mod imp {
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };

    use baukit_trace::{SelectedTraceSink, TraceRun};
    use uuid::Uuid;

    use super::{SERVICE_TAB, SessionTraceError, lines};

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Tracer(Option<Arc<Inner>>);

    #[derive(Debug)]
    struct Inner {
        sink: SelectedTraceSink,
        families: Mutex<HashMap<Uuid, HashMap<Uuid, i64>>>,
        turn: tokio::sync::Mutex<()>,
    }

    /// Held for a whole refresh while a trace is attached.
    pub(crate) type Turn<'a> = Option<tokio::sync::MutexGuard<'a, ()>>;

    /// The family's row count and the presented row's number, if this process
    /// numbered the family.
    #[derive(Clone, Copy)]
    struct Rows {
        cookie: i64,
        nrows: i64,
    }

    impl Tracer {
        pub(crate) const fn none() -> Self {
            Self(None)
        }

        pub(crate) fn from_env(process: &str) -> Result<Self, SessionTraceError> {
            let run =
                TraceRun::new(process, 0).map_err(|_| SessionTraceError(process.to_owned()))?;
            Ok(Self::from_sink(SelectedTraceSink::from_env(run)))
        }

        pub(crate) fn from_sink(sink: SelectedTraceSink) -> Self {
            Self(Some(Arc::new(Inner {
                sink,
                families: Mutex::new(HashMap::new()),
                turn: tokio::sync::Mutex::new(()),
            })))
        }

        #[cfg(test)]
        pub(crate) async fn finish(&self) -> Result<(), baukit_trace::TraceError> {
            use baukit_trace::TraceSink as _;
            match &self.0 {
                Some(inner) => inner.sink.finish().await,
                None => Ok(()),
            }
        }

        pub(crate) async fn turn(&self) -> Turn<'_> {
            match &self.0 {
                Some(inner) => Some(inner.turn.lock().await),
                None => None,
            }
        }

        fn with_families<T>(
            &self,
            update: impl FnOnce(&mut HashMap<Uuid, HashMap<Uuid, i64>>) -> Option<T>,
        ) -> Option<T> {
            let inner = self.0.as_ref()?;
            let mut families = inner.families.lock().ok()?;
            update(&mut families)
        }

        /// Numbers `row` as the family's next row and returns the new count.
        fn number(&self, family: Uuid, row: Uuid, first: bool) -> Option<i64> {
            self.with_families(|families| {
                let rows = if first {
                    families.insert(family, HashMap::new());
                    families.get_mut(&family)?
                } else {
                    families.get_mut(&family)?
                };
                let next = i64::try_from(rows.len()).ok()?.checked_add(1)?;
                rows.insert(row, next);
                Some(next)
            })
        }

        fn rows(&self, family: Uuid, presented: Uuid) -> Option<Rows> {
            self.with_families(|families| {
                let rows = families.get(&family)?;
                Some(Rows {
                    cookie: *rows.get(&presented)?,
                    nrows: i64::try_from(rows.len()).ok()?,
                })
            })
        }

        pub(crate) fn first_row(&self, family: Uuid, row: Uuid) {
            self.number(family, row, true);
        }

        pub(crate) fn next_row(&self, family: Uuid, row: Uuid) {
            self.number(family, row, false);
        }

        async fn begin(&self, family: Uuid, presented: Uuid) -> Option<&SelectedTraceSink> {
            let inner = self.0.as_ref()?;
            let rows = self.rows(family, presented)?;
            lines::begin(&inner.sink, SERVICE_TAB, family, rows.cookie, rows.nrows).await;
            Some(&inner.sink)
        }

        pub(crate) async fn replay(&self, family: Uuid, presented: Uuid, logged_out: bool) {
            if let Some(sink) = self.begin(family, presented).await {
                lines::replay(sink, SERVICE_TAB, family, !logged_out, logged_out).await;
            }
        }

        pub(crate) async fn idp_refresh(&self, family: Uuid, presented: Uuid, logged_out: bool) {
            if let Some(sink) = self.begin(family, presented).await {
                lines::idp_refresh(sink, SERVICE_TAB, family, None, logged_out).await;
            }
        }

        pub(crate) async fn revoked(&self, family: Uuid, presented: Uuid, idp: bool) {
            if idp {
                self.idp_refresh(family, presented, true).await;
            } else {
                self.replay(family, presented, true).await;
            }
        }

        pub(crate) async fn committed(&self, family: Uuid, successor: Uuid) {
            let Some(inner) = self.0.as_ref() else { return };
            let Some(nrows) = self.number(family, successor, false) else {
                return;
            };
            lines::commit_store(&inner.sink, SERVICE_TAB, family, nrows, None).await;
        }
    }
}

/// One trace line per model step, shared by the service and the driver.
#[cfg(feature = "trace-validation")]
pub(crate) mod lines {
    use baukit_trace::{TraceSink, trace_event};
    use uuid::Uuid;

    const MODEL: &str = "BffSessionFamily";

    /// What the browser did with a rotated cookie. Only a test that drives the
    /// browser knows it.
    #[derive(Clone, Copy, Debug)]
    pub(crate) struct Browser {
        pub(crate) delivered: bool,
        /// The jar's row after the response.
        pub(crate) cookie: i64,
    }

    /// `Begin(tab)`: the refresh holds the presented row's lock.
    pub(crate) async fn begin<S: TraceSink + Sync>(
        sink: &S,
        tab: &str,
        family: Uuid,
        cookie: i64,
        nrows: i64,
    ) {
        trace_event!(sink, model: MODEL, node: tab, event: "Begin",
            args: { family: family.to_string(), tab: tab },
            state: { cookie: cookie, nrows: nrows });
    }

    /// `Replay(tab)`: the presented row was rotated.
    pub(crate) async fn replay<S: TraceSink + Sync>(
        sink: &S,
        tab: &str,
        family: Uuid,
        access: bool,
        logged_out: bool,
    ) {
        trace_event!(sink, model: MODEL, node: tab, event: "Replay",
            args: { family: family.to_string(), tab: tab },
            state: { access: access, loggedOut: logged_out });
    }

    /// `IdpRefresh(tab)`. `idp_cur` is the IdP's live token number, known
    /// only to a test that runs the IdP.
    pub(crate) async fn idp_refresh<S: TraceSink + Sync>(
        sink: &S,
        tab: &str,
        family: Uuid,
        idp_cur: Option<i64>,
        logged_out: bool,
    ) {
        match idp_cur {
            Some(idp_cur) => {
                trace_event!(sink, model: MODEL, node: tab, event: "IdpRefresh",
                    args: { family: family.to_string(), tab: tab },
                    state: { idpCur: idp_cur, loggedOut: logged_out });
            }
            None => {
                trace_event!(sink, model: MODEL, node: tab, event: "IdpRefresh",
                    args: { family: family.to_string(), tab: tab },
                    state: { loggedOut: logged_out });
            }
        }
    }

    /// `CommitStore(tab, delivered)` with the family's row count afterwards.
    pub(crate) async fn commit_store<S: TraceSink + Sync>(
        sink: &S,
        tab: &str,
        family: Uuid,
        nrows: i64,
        browser: Option<Browser>,
    ) {
        match browser {
            Some(Browser { delivered, cookie }) => {
                trace_event!(sink, model: MODEL, node: tab, event: "CommitStore",
                    args: { family: family.to_string(), tab: tab },
                    state: { cookie: cookie, delivered: delivered, nrows: nrows });
            }
            None => {
                trace_event!(sink, model: MODEL, node: tab, event: "CommitStore",
                    args: { family: family.to_string(), tab: tab },
                    state: { nrows: nrows });
            }
        }
    }
}
