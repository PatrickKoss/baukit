//! BffSessionFamily trace events (`models/BffSessionFamily`).
//!
//! [`SessionTrace`] is what the service emits through. `lines` is the one
//! mapping from a model step to a trace line; the service and the
//! `trace_tests` driver both call it. Without the `trace-validation` feature
//! every method is a no-op and [`SessionTrace`] holds nothing.
//!
//! The service logs a family only when this process saw its exchange, because
//! the model numbers rows from the family's first one. Rows are numbered in
//! the order the process committed them. When another instance rotated the
//! family, a cookie may name a row that this process does not know, and that
//! refresh logs nothing. So a trace with several API instances can miss steps,
//! and the trace does not report them as lost. Every line carries the family id in
//! `args.family`, which `BffSessionFamilyTrace.project` splits on.
//!
//! Each refresh takes a tab from a pool of the model's three tabs when it
//! starts and frees it when it ends, the lowest free one first. A fourth
//! refresh in flight logs the tab `overflow`, which the trace spec rejects.
//!
//! `CommitStore`, and `Replay` or `IdpRefresh` when they revoke the family, are
//! committed to the database. They go through [`SessionTrace::committed`] and
//! [`SessionTrace::revoked`], so moving them into the statement that commits
//! them is a change in one place.

use std::future::Future;

use uuid::Uuid;

use super::login_trace::Logins;
pub(crate) use imp::Turn;

#[cfg(feature = "trace-validation")]
pub(crate) mod lines;

/// A trace process name that is not ASCII letters, digits, `_` and `-`.
#[derive(Debug, thiserror::Error)]
#[error("invalid trace process name {0:?}")]
pub struct SessionTraceError(String);

#[cfg(feature = "trace-validation")]
impl SessionTraceError {
    pub(crate) fn new(process: &str) -> Self {
        Self(process.to_owned())
    }
}

/// The BffSessionFamily trace output of one process. Attach it with
/// `BrowserSessionState::with_trace`.
///
/// Without the `trace-validation` feature it is empty and changes nothing.
#[derive(Clone, Debug, Default)]
pub struct SessionTrace(imp::Tracer, Logins);

impl SessionTrace {
    /// A trace that writes nothing.
    #[must_use]
    pub const fn disabled() -> Self {
        Self(imp::Tracer::none(), Logins::none())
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
        Ok(Self(imp::Tracer::from_env(process)?, Logins::none()))
    }

    /// Also writes an ErasureSaga `Login` line for every sign-in into
    /// `baukit_trace_events` on `pool`, so an erasure trace sees the subject's
    /// sessions. Needs the `trace-validation` feature and `BAUKIT_TRACE_DIR`;
    /// otherwise it writes nothing. `process` names these lines, as in
    /// [`Self::from_env`].
    ///
    /// # Errors
    /// [`SessionTraceError`] when the feature is on and `process` is not ASCII
    /// letters, digits, `_` and `-`.
    pub fn with_subject_logins(
        self,
        process: &str,
        pool: sqlx::PgPool,
    ) -> Result<Self, SessionTraceError> {
        Ok(Self(self.0, Logins::from_env(process, pool)?))
    }

    /// [`Self::with_subject_logins`] through `sink`, for trace tests.
    #[cfg(feature = "trace-validation")]
    #[doc(hidden)]
    #[must_use]
    pub fn with_subject_login_sink(
        self,
        sink: baukit_trace::SelectedTraceSink,
        pool: sqlx::PgPool,
    ) -> Self {
        Self(self.0, Logins::from_sink(sink, pool))
    }

    /// The ErasureSaga `Login` of a sign-in by `subject`. The exchange calls it
    /// after the session committed. Public for trace tests of other crates,
    /// which sign in without a browser.
    #[doc(hidden)]
    pub fn signed_in<'a>(
        &'a self,
        subject: &'a str,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send + 'a {
        protocol::login();
        self.1.signed_in(subject)
    }

    #[cfg(all(test, feature = "trace-validation"))]
    pub(crate) fn from_sink(sink: baukit_trace::SelectedTraceSink) -> Self {
        Self(imp::Tracer::from_sink(sink), Logins::none())
    }

    #[cfg(all(test, feature = "trace-validation"))]
    pub(crate) async fn finish(&self) -> Result<(), baukit_trace::TraceError> {
        self.0.finish().await
    }

    /// The purge ran, and `gone` says whether it deleted `family`.
    #[cfg(all(test, feature = "trace-validation"))]
    pub(crate) async fn purged(&self, family: Uuid, gone: bool) {
        self.0.purged(family, gone).await;
    }

    /// Takes the refresh's tab now, then waits until no other refresh is
    /// logging, so a commit's line is written before the next `Begin`. Hold
    /// the turn for the whole refresh.
    pub(crate) fn turn(&self) -> impl Future<Output = Turn<'_>> + Send {
        self.0.turn()
    }

    /// `exchange` committed the first row of a new family.
    pub(crate) fn exchanged(&self, family: Uuid, row: Uuid) {
        self.0.first_row(family, row);
    }

    /// `replay` served the head's grace access token: `Begin`, `Replay`.
    pub(crate) fn grace_replay<'a>(
        &'a self,
        turn: &'a Turn<'_>,
        family: Uuid,
        presented: Uuid,
    ) -> impl Future<Output = ()> + Send + 'a {
        protocol::step(Step::GraceReplay);
        self.0.step(turn, family, presented, Step::GraceReplay)
    }

    /// The IdP rotated the presented token: `Begin`, `IdpRefresh`.
    pub(crate) fn idp_rotated<'a>(
        &'a self,
        turn: &'a Turn<'_>,
        family: Uuid,
        presented: Uuid,
    ) -> impl Future<Output = ()> + Send + 'a {
        protocol::step(Step::IdpRotated);
        self.0.step(turn, family, presented, Step::IdpRotated)
    }

    /// A recovery refreshed the family's head at the IdP after the
    /// head's grace passed: `Begin`, `GraceLapse` of the head, `RecoverHead`.
    pub(crate) fn head_recovered<'a>(
        &'a self,
        turn: &'a Turn<'_>,
        family: Uuid,
        presented: Uuid,
    ) -> impl Future<Output = ()> + Send + 'a {
        protocol::step(Step::RecoverHead);
        self.0.step(turn, family, presented, Step::RecoverHead)
    }

    /// The family was revoked and that revocation committed: `Begin`, then
    /// `IdpRefresh` or `RecoverHead` when the IdP refused the token, or `Replay` when a rotated
    /// cookie came back, preceded by `GraceLapse` when the head is unused
    /// and its grace had passed.
    pub(crate) fn revoked<'a>(
        &'a self,
        turn: &'a Turn<'_>,
        family: Uuid,
        presented: Uuid,
        revoke: Revoke,
    ) -> impl Future<Output = ()> + Send + 'a {
        let step = match revoke {
            Revoke::Idp => Step::IdpRevoked,
            Revoke::UnusedHead => Step::HeadRefused,
            Revoke::Replay { lapsed: false } => Step::RevokingReplay,
            Revoke::Replay { lapsed: true } => Step::LapsedReplay,
        };
        protocol::step(step);
        self.0.step(turn, family, presented, step)
    }

    /// The rotated successor committed: `CommitStore`.
    pub(crate) fn committed<'a>(
        &'a self,
        turn: &'a Turn<'_>,
        family: Uuid,
        successor: Uuid,
    ) -> impl Future<Output = ()> + Send + 'a {
        protocol::commit_store();
        self.0.committed(turn, family, successor)
    }

    /// The rotated successor was not stored, and the transaction and its locks are gone:
    /// `StoreFailed`. `CommitStore` or `StoreAbandoned` follows once a later attempt ends.
    pub(crate) fn store_failed<'a>(
        &'a self,
        turn: &'a Turn<'_>,
        family: Uuid,
    ) -> impl Future<Output = ()> + Send + 'a {
        protocol::store_failed();
        self.0.unstored(turn, family, Unstored::Failed)
    }

    /// The family ended before the successor was stored: `StoreAbandoned`.
    pub(crate) fn store_abandoned<'a>(
        &'a self,
        turn: &'a Turn<'_>,
        family: Uuid,
    ) -> impl Future<Output = ()> + Send + 'a {
        protocol::store_abandoned();
        self.0.unstored(turn, family, Unstored::Abandoned)
    }

    /// Another request rotates the head, so this one waits: `Begin`, `BackOff`. Its next step then
    /// logs `LookAgain` in place of `Begin`. It logs nothing when it waits once more.
    pub(crate) fn waits<'a>(
        &'a self,
        turn: &'a mut Turn<'_>,
        family: Uuid,
        presented: Uuid,
    ) -> impl Future<Output = ()> + Send + 'a {
        self.0.waits(turn, family, presented)
    }

    /// The request was held up while a newer cookie was used: `LookAgain`, `GiveWay`. It logs nothing
    /// when that was its first look, because no line said then that it arrived.
    pub(crate) fn gave_way<'a>(
        &'a self,
        turn: &'a Turn<'_>,
        family: Uuid,
        presented: Uuid,
    ) -> impl Future<Output = ()> + Send + 'a {
        protocol::step(Step::GiveWay);
        self.0.step(turn, family, presented, Step::GiveWay)
    }

    /// Lets other refreshes log while this one waits without a lock. It keeps its tab.
    pub(crate) fn pause(&self, turn: &mut Turn<'_>) {
        self.0.pause(turn);
    }

    /// Ends a [`Self::pause`].
    pub(crate) fn resume<'a>(
        &'a self,
        turn: &'a mut Turn<'_>,
    ) -> impl Future<Output = ()> + Send + 'a {
        self.0.resume(turn)
    }

    /// The browser gave up the cookie of `presented`: `Logout` or `SignIn`, after the commit.
    pub(crate) fn left<'a>(
        &'a self,
        turn: &'a Turn<'_>,
        family: Uuid,
        presented: Uuid,
        left: Left,
    ) -> impl Future<Output = ()> + Send + 'a {
        protocol::left(left);
        self.0.left(turn, family, presented, left)
    }
}

/// Why a rotated successor is not in the store.
#[derive(Clone, Copy, Debug)]
enum Unstored {
    Failed,
    Abandoned,
}

/// How the browser left a family.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Left {
    /// A logout deleted the family.
    Logout,
    /// A logout with a cookie before an unused head deleted the family.
    LogoutAfterLostResponse,
    /// A logout with a rotated cookie revoked the family as reuse. `lapsed` when the head is unused
    /// and its grace had passed, so only `LOST_RESPONSE_CAP` or an expiry refused the cookie.
    ReusedLogout { lapsed: bool },
    /// A sign-in with the family's cookie revoked it.
    SignIn,
}

/// Why a refresh revoked the family.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Revoke {
    /// The IdP answered `invalid_grant`.
    Idp,
    /// The IdP answered `invalid_grant` for the token of an unused head past its grace.
    UnusedHead,
    /// A rotated row came back; `lapsed` when the head is unused and its grace had passed.
    Replay { lapsed: bool },
}

/// The lines a refresh logs after `Begin`.
#[derive(Clone, Copy, Debug)]
enum Step {
    GraceReplay,
    RevokingReplay,
    LapsedReplay,
    IdpRotated,
    IdpRevoked,
    RecoverHead,
    HeadRefused,
    GiveWay,
}

/// The always-on half of every BffSessionFamily step: one `baukit::protocol`
/// span event per model step, with nodes that are roles and flags that are
/// the step's outcome. Never a family, row, session or tab.
mod protocol {
    use baukit_trace::protocol_event;

    use super::{Left, Step};

    const MODEL: &str = "BffSessionFamily";
    const REFRESH: &str = "refresh";
    const BROWSER: &str = "browser";

    pub(super) fn step(step: Step) {
        protocol_event!(MODEL, REFRESH, "Begin");
        match step {
            Step::GraceReplay => replay(true, false),
            Step::RevokingReplay => replay(false, true),
            Step::LapsedReplay => {
                grace_lapse();
                replay(false, true);
            }
            Step::IdpRotated => idp_refresh("IdpRefresh", false),
            Step::IdpRevoked => idp_refresh("IdpRefresh", true),
            Step::RecoverHead => {
                grace_lapse();
                idp_refresh("RecoverHead", false);
            }
            Step::HeadRefused => {
                grace_lapse();
                idp_refresh("RecoverHead", true);
            }
            Step::GiveWay => protocol_event!(MODEL, REFRESH, "GiveWay"),
        }
    }

    /// ErasureSaga's `Login`: a sign-in starts a session for the subject.
    pub(super) fn login() {
        protocol_event!("ErasureSaga", "user", "Login");
    }

    pub(super) fn commit_store() {
        protocol_event!(MODEL, REFRESH, "CommitStore");
    }

    pub(super) fn store_failed() {
        protocol_event!(MODEL, REFRESH, "StoreFailed");
    }

    pub(super) fn store_abandoned() {
        protocol_event!(MODEL, REFRESH, "StoreAbandoned");
    }

    pub(super) fn left(left: Left) {
        match left {
            Left::Logout => logout(true, false),
            Left::LogoutAfterLostResponse => {
                grace_lapse();
                logout(true, false);
            }
            Left::ReusedLogout { lapsed } => {
                if lapsed {
                    grace_lapse();
                }
                logout(false, true);
            }
            Left::SignIn => protocol_event!(MODEL, BROWSER, "SignIn"),
        }
    }

    fn logout(gone: bool, revoked: bool) {
        protocol_event!(MODEL, BROWSER, "Logout", { gone: gone, revoked: revoked });
    }

    fn replay(access: bool, logged_out: bool) {
        protocol_event!(MODEL, REFRESH, "Replay", { access: access, logged_out: logged_out });
    }

    fn idp_refresh(event: &str, logged_out: bool) {
        protocol_event!(MODEL, REFRESH, event, { logged_out: logged_out });
    }

    fn grace_lapse() {
        protocol_event!(MODEL, "clock", "GraceLapse");
    }
}

#[cfg(not(feature = "trace-validation"))]
mod imp {
    use std::future::{Future, ready};

    use uuid::Uuid;

    use super::{Left, SessionTraceError, Step, Unstored};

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

        pub(crate) const fn pause(&self, _turn: &mut Turn<'_>) {}

        pub(crate) fn resume(&self, _turn: &mut Turn<'_>) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(crate) fn waits(
            &self,
            _turn: &mut Turn<'_>,
            _family: Uuid,
            _presented: Uuid,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(crate) fn unstored(
            &self,
            _turn: &Turn<'_>,
            _family: Uuid,
            _unstored: Unstored,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(crate) fn step(
            &self,
            _turn: &Turn<'_>,
            _family: Uuid,
            _presented: Uuid,
            _step: Step,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(crate) fn committed(
            &self,
            _turn: &Turn<'_>,
            _family: Uuid,
            _successor: Uuid,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(crate) fn left(
            &self,
            _turn: &Turn<'_>,
            _family: Uuid,
            _presented: Uuid,
            _left: Left,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }
    }
}

#[cfg(feature = "trace-validation")]
mod imp {
    use std::{
        collections::{HashMap, HashSet},
        sync::{Arc, Mutex, MutexGuard, PoisonError},
    };

    use baukit_trace::{SelectedTraceSink, TraceRun};
    use uuid::Uuid;

    use super::{Left, SessionTraceError, Step, Unstored, lines};

    /// `Tabs` in `BffSessionFamilyTrace.cfg`.
    const TABS: [&str; 3] = ["t1", "t2", "t3"];
    /// The tab of a refresh that found every tab taken. Not in `Tabs`, so the
    /// trace spec rejects its lines.
    pub(super) const OVERFLOW_TAB: &str = "overflow";

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Tracer(Option<Arc<Inner>>);

    #[derive(Debug)]
    struct Inner {
        sink: SelectedTraceSink,
        families: Mutex<HashMap<Uuid, Family>>,
        tabs: Mutex<[bool; TABS.len()]>,
        turn: tokio::sync::Mutex<()>,
    }

    /// A family's row numbers in commit order and the rows whose grace
    /// lapse was logged.
    #[derive(Debug, Default)]
    struct Family {
        rows: HashMap<Uuid, i64>,
        lapsed: HashSet<i64>,
    }

    /// A refresh's tab and its place in line. Frees the tab on drop.
    #[derive(Debug, Default)]
    pub(crate) struct Turn<'a> {
        slot: Option<(&'a Inner, Option<usize>)>,
        guard: Option<tokio::sync::MutexGuard<'a, ()>>,
        /// `Begin` and `BackOff` are logged.
        waits: bool,
    }

    impl Turn<'_> {
        pub(super) fn tab(&self) -> &'static str {
            match self.slot {
                Some((_, Some(index))) => TABS.get(index).copied().unwrap_or(OVERFLOW_TAB),
                _ => OVERFLOW_TAB,
            }
        }
    }

    impl Drop for Turn<'_> {
        fn drop(&mut self) {
            if let Some((inner, Some(index))) = self.slot
                && let Some(taken) = locked(&inner.tabs).get_mut(index)
            {
                *taken = false;
            }
        }
    }

    /// The presented row's number and the family's row count.
    #[derive(Clone, Copy)]
    struct Rows {
        cookie: i64,
        nrows: i64,
    }

    /// A panic elsewhere must not end the trace, because TLC accepts one that ends early.
    fn locked<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
        state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    impl Inner {
        /// The lowest free tab, taken. `None` when all are taken.
        fn take_tab(&self) -> Option<usize> {
            let mut tabs = locked(&self.tabs);
            let index = tabs.iter().position(|taken| !taken)?;
            *tabs.get_mut(index)? = true;
            Some(index)
        }
    }

    impl Tracer {
        pub(crate) const fn none() -> Self {
            Self(None)
        }

        pub(crate) fn from_env(process: &str) -> Result<Self, SessionTraceError> {
            let run = TraceRun::new(process, 0).map_err(|_| SessionTraceError::new(process))?;
            Ok(Self::from_sink(SelectedTraceSink::from_env(run)))
        }

        pub(crate) fn from_sink(sink: SelectedTraceSink) -> Self {
            Self(Some(Arc::new(Inner {
                sink,
                families: Mutex::new(HashMap::new()),
                tabs: Mutex::new([false; TABS.len()]),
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

        #[cfg(test)]
        pub(crate) async fn purged(&self, family: Uuid, gone: bool) {
            if let Some(inner) = self.0.as_ref() {
                lines::purge(&inner.sink, family, gone).await;
            }
        }

        /// Takes the tab before waiting, so refreshes that wait hold tabs too.
        pub(crate) fn turn(&self) -> impl std::future::Future<Output = Turn<'_>> + Send {
            let slot = self.0.as_deref().map(|inner| (inner, inner.take_tab()));
            async move {
                let guard = match slot {
                    Some((inner, _)) => Some(inner.turn.lock().await),
                    None => None,
                };
                Turn {
                    slot,
                    guard,
                    waits: false,
                }
            }
        }

        pub(crate) fn pause(&self, turn: &mut Turn<'_>) {
            turn.guard = None;
        }

        pub(crate) async fn resume(&self, turn: &mut Turn<'_>) {
            if let Some((inner, _)) = turn.slot {
                turn.guard = Some(inner.turn.lock().await);
            }
        }

        pub(crate) async fn waits(&self, turn: &mut Turn<'_>, family: Uuid, presented: Uuid) {
            let Some(inner) = self.0.as_ref() else { return };
            let Some(rows) = self.rows(family, presented) else {
                return;
            };
            if std::mem::replace(&mut turn.waits, true) {
                return;
            }
            let (sink, tab) = (&inner.sink, turn.tab());
            lines::begin(sink, tab, family, rows.cookie, rows.nrows).await;
            lines::back_off(sink, tab, family).await;
        }

        pub(crate) async fn unstored(&self, turn: &Turn<'_>, family: Uuid, unstored: Unstored) {
            let Some(inner) = self.0.as_ref() else { return };
            if self.with_family(family, |_| Some(())).is_none() {
                return;
            }
            let (sink, tab) = (&inner.sink, turn.tab());
            match unstored {
                Unstored::Failed => lines::store_failed(sink, tab, family).await,
                Unstored::Abandoned => lines::store_abandoned(sink, tab, family).await,
            }
        }

        fn with_family<T>(
            &self,
            family: Uuid,
            update: impl FnOnce(&mut Family) -> Option<T>,
        ) -> Option<T> {
            let inner = self.0.as_ref()?;
            update(locked(&inner.families).get_mut(&family)?)
        }

        pub(crate) fn first_row(&self, family: Uuid, row: Uuid) {
            let Some(inner) = self.0.as_ref() else { return };
            let mut first = Family::default();
            first.rows.insert(row, 1);
            locked(&inner.families).insert(family, first);
        }

        fn rows(&self, family: Uuid, presented: Uuid) -> Option<Rows> {
            self.with_family(family, |family| {
                Some(Rows {
                    cookie: *family.rows.get(&presented)?,
                    nrows: i64::try_from(family.rows.len()).ok()?,
                })
            })
        }

        /// Logs once that the grace of row `row` passed.
        async fn lapse(&self, sink: &SelectedTraceSink, family: Uuid, row: i64) {
            let first = self.with_family(family, |family| Some(family.lapsed.insert(row)));
            if first.unwrap_or(false) {
                lines::grace_lapse(sink, family, row).await;
            }
        }

        pub(crate) async fn step(
            &self,
            turn: &Turn<'_>,
            family: Uuid,
            presented: Uuid,
            step: Step,
        ) {
            let Some(inner) = self.0.as_ref() else { return };
            let Some(rows) = self.rows(family, presented) else {
                return;
            };
            if matches!(step, Step::GiveWay) && !turn.waits {
                return;
            }
            let (sink, tab) = (&inner.sink, turn.tab());
            if turn.waits {
                lines::look_again(sink, tab, family).await;
            } else {
                lines::begin(sink, tab, family, rows.cookie, rows.nrows).await;
            }
            match step {
                Step::GiveWay => lines::give_way(sink, tab, family).await,
                Step::GraceReplay => lines::replay(sink, tab, family, true, false).await,
                Step::RevokingReplay => lines::replay(sink, tab, family, false, true).await,
                Step::LapsedReplay => {
                    self.lapse(sink, family, rows.nrows).await;
                    lines::replay(sink, tab, family, false, true).await;
                }
                Step::IdpRotated => lines::idp_refresh(sink, tab, family, None, false).await,
                Step::IdpRevoked => lines::idp_refresh(sink, tab, family, None, true).await,
                Step::RecoverHead => {
                    self.lapse(sink, family, rows.nrows).await;
                    lines::recover_head(sink, tab, family, None, false).await;
                }
                Step::HeadRefused => {
                    self.lapse(sink, family, rows.nrows).await;
                    lines::recover_head(sink, tab, family, None, true).await;
                }
            }
        }

        pub(crate) async fn committed(&self, turn: &Turn<'_>, family: Uuid, successor: Uuid) {
            let Some(inner) = self.0.as_ref() else { return };
            let nrows = self.with_family(family, |family| {
                let next = i64::try_from(family.rows.len()).ok()?.checked_add(1)?;
                family.rows.insert(successor, next);
                Some(next)
            });
            if let Some(nrows) = nrows {
                lines::commit_store(&inner.sink, turn.tab(), family, nrows, None).await;
            }
        }

        pub(crate) async fn left(
            &self,
            turn: &Turn<'_>,
            family: Uuid,
            presented: Uuid,
            left: Left,
        ) {
            let Some(inner) = self.0.as_ref() else { return };
            let Some(rows) = self.rows(family, presented) else {
                return;
            };
            let (sink, tab) = (&inner.sink, turn.tab());
            match left {
                Left::Logout => {
                    lines::logout(sink, tab, family, rows.cookie, lines::Ended::Deleted).await
                }
                Left::LogoutAfterLostResponse => {
                    self.lapse(sink, family, rows.nrows).await;
                    lines::logout(sink, tab, family, rows.cookie, lines::Ended::Deleted).await;
                }
                Left::ReusedLogout { lapsed } => {
                    if lapsed {
                        self.lapse(sink, family, rows.nrows).await;
                    }
                    lines::logout(sink, tab, family, rows.cookie, lines::Ended::Revoked).await;
                }
                Left::SignIn => lines::sign_in(sink, tab, family, rows.cookie, true).await,
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use baukit_trace::{SelectedTraceSink, TraceRun};
        use uuid::Uuid;

        use super::{OVERFLOW_TAB, Tracer};

        #[test]
        fn a_panic_under_the_lock_leaves_the_families() {
            let run = TraceRun::new("poisoned", 1).expect("a valid trace name");
            let tracer = Tracer::from_sink(SelectedTraceSink::from_dir(None, run));
            let (family, row) = (Uuid::from_u128(1), Uuid::from_u128(2));
            tracer.first_row(family, row);
            let poisoned = tracer.clone();
            let panicked = std::thread::spawn(move || {
                poisoned.with_family(family, |_| -> Option<()> { panic!("under the lock") })
            });
            assert!(panicked.join().is_err());

            let rows = tracer.rows(family, row).expect("the known row");
            assert_eq!((rows.cookie, rows.nrows), (1, 1));
        }

        #[tokio::test]
        async fn refreshes_take_the_lowest_free_tab_and_overflow_past_three() {
            let run = TraceRun::new("tab_pool", 1).expect("a valid trace name");
            let tracer = Tracer::from_sink(SelectedTraceSink::from_dir(None, run));
            let first = tracer.turn().await;
            let (second, third, fourth) = (tracer.turn(), tracer.turn(), tracer.turn());
            drop(first);
            let second = second.await;
            assert_eq!(second.tab(), "t2");
            drop(second);
            let third = third.await;
            assert_eq!(third.tab(), "t3");
            drop(third);
            assert_eq!(fourth.await.tab(), OVERFLOW_TAB);
            assert_eq!(tracer.turn().await.tab(), "t1");
        }
    }
}
