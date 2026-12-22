//! SuiteLink trace events (`models/SuiteLink`).
//!
//! [`SuiteLinkTrace`] is one app's side of the link protocol. The initiator logs
//! `Start`, `CompletePrepare` and `Persist`, the authorizer logs `Authorize` and
//! `ExchangeAtA`. It needs the features
//! `trace-validation`, `http` and `delivery`; without one of them it holds nothing
//! and every method is a no-op.
//!
//! Each app keeps a Lamport clock and writes a line at `seq = clock`. The clock
//! travels as `baukit=lc:<n>`, in `tracestate` on a suite request and in
//! `baukit-trace-clock` on the answer, because `baukit_http::layers` replaces the
//! answer's `tracestate`. A client that copies it from one answer into its next
//! request orders two apps that never call each other. A step takes its `seq` inside the
//! transaction that holds the request or code row lock and is written after the
//! commit, so concurrent steps keep their commit order.
//!
//! Every line carries `args.request`, the hex state hash, which
//! `SuiteLinkTrace.project` splits on. An exchange carries it and the completer
//! in a second `tracestate` member.

use std::{future::Future, path::Path};

use uuid::Uuid;

/// The trace could not be set up or lost a line.
#[derive(Debug, thiserror::Error)]
pub enum SuiteLinkTraceError {
    /// A process name that is not ASCII letters, digits, `_` and `-`.
    #[error("invalid trace process name {0:?}")]
    Name(String),
    /// Writing a line failed; later lines were dropped.
    #[error("suite link trace write failed: {0}")]
    Write(String),
}

/// One app's SuiteLink trace. Pass it to `PostgresSuiteBuilder::link_trace`.
#[derive(Clone, Debug, Default)]
pub struct SuiteLinkTrace(imp::App);

/// A step's place in the trace, taken before its commit.
#[derive(Clone, Copy, Debug)]
pub(super) struct Step(imp::Seq);

/// One `complete` call of a link request.
#[derive(Clone, Debug)]
pub(super) struct Completer(imp::Completer);

impl SuiteLinkTrace {
    /// A trace that writes nothing.
    #[must_use]
    pub fn disabled() -> Self {
        Self::default()
    }

    /// With the `trace-validation` feature and `BAUKIT_TRACE_DIR` set, writes
    /// `<dir>/SuiteLink/<process>-0.ndjson`. Otherwise writes nothing.
    ///
    /// # Errors
    /// [`SuiteLinkTraceError::Name`] when the feature is on and `process` is not
    /// ASCII letters, digits, `_` and `-`.
    pub fn from_env(process: &str) -> Result<Self, SuiteLinkTraceError> {
        imp::App::new(imp::env_dir().as_deref(), process).map(Self)
    }

    /// As [`Self::from_env`], under `dir` instead of `BAUKIT_TRACE_DIR`.
    ///
    /// # Errors
    /// As [`Self::from_env`].
    pub fn in_dir(dir: &Path, process: &str) -> Result<Self, SuiteLinkTraceError> {
        imp::App::new(Some(dir.as_os_str()), process).map(Self)
    }

    /// The first write error since the trace was created.
    ///
    /// # Errors
    /// [`SuiteLinkTraceError::Write`] when a line was lost.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn finish(&self) -> Result<(), SuiteLinkTraceError> {
        self.0.finish().await
    }

    /// Takes the next `seq`. Call it while holding the row lock of the step.
    pub(super) fn step(&self) -> Step {
        Step(self.0.step())
    }

    pub(super) async fn started(&self, step: Step, state_hash: &[u8; 32]) {
        protocol::step(protocol::INITIATOR, "Start");
        self.0.request(step.0, "Start", state_hash).await;
    }

    pub(super) async fn authorized(&self, step: Step, state_hash: &[u8; 32]) {
        protocol::step(protocol::AUTHORIZER, "Authorize");
        self.0.request(step.0, "Authorize", state_hash).await;
    }

    /// `complete` committed its prepared exchange with `link`.
    pub(super) async fn prepared(
        &self,
        step: Step,
        state_hash: &[u8; 32],
        link: Uuid,
    ) -> Completer {
        protocol::prepared(false);
        Completer(self.0.prepared(step.0, state_hash, link, false).await)
    }

    /// `complete` found the request consumed and returns `link`.
    pub(super) async fn returned(&self, step: Step, state_hash: &[u8; 32], link: Uuid) {
        protocol::prepared(true);
        self.0.prepared(step.0, state_hash, link, true).await;
    }

    /// Runs a peer exchange whose `tracestate` names `completer`.
    pub(super) async fn exchanging<F: Future + Send>(
        &self,
        completer: &Completer,
        exchange: F,
    ) -> F::Output {
        self.0.exchanging(&completer.0, exchange).await
    }

    /// The authorizer answered an exchange that carried `link`.
    pub(super) async fn exchanged(&self, step: Step, link: Uuid, ok: bool) {
        protocol::exchanged(ok);
        self.0.exchanged(step.0, link, ok).await;
    }

    pub(super) async fn persisted(&self, step: Step, completer: &Completer, link: Uuid) {
        protocol::step(protocol::INITIATOR, "Persist");
        self.0.persisted(step.0, &completer.0, link).await;
    }
}

/// The answer header with the app's clock.
#[cfg(feature = "delivery")]
pub(crate) const CLOCK_HEADER: &str = "baukit-trace-clock";

/// The `tracestate` an outgoing exchange carries.
#[cfg(feature = "delivery")]
pub(crate) fn outgoing_tracestate() -> Option<String> {
    imp::outgoing()
}

/// Reads the peer's clock from the [`CLOCK_HEADER`] of its answer.
#[cfg(feature = "delivery")]
pub(crate) fn observe_clock(clock: &str) {
    imp::observe(clock);
}

/// Reads `tracestate` from each request and answers with the app's clock.
#[cfg(all(feature = "http", feature = "delivery"))]
pub(crate) fn propagate(router: axum::Router) -> axum::Router {
    imp::propagate(router)
}

/// One `baukit.protocol` span event per step, in every build. Nodes are roles
/// and fields are outcome flags, never request hashes or link ids.
mod protocol {
    use baukit_trace::protocol_event;

    const MODEL: &str = "SuiteLink";
    pub(super) const INITIATOR: &str = "initiator";
    pub(super) const AUTHORIZER: &str = "authorizer";

    pub(super) fn step(node: &'static str, event: &'static str) {
        protocol_event!(MODEL, node, event);
    }

    pub(super) fn prepared(returned: bool) {
        protocol_event!(MODEL, INITIATOR, "CompletePrepare", { returned: returned });
    }

    pub(super) fn exchanged(ok: bool) {
        protocol_event!(MODEL, AUTHORIZER, "ExchangeAtA", { ok: ok });
    }
}

#[cfg(not(all(feature = "trace-validation", feature = "delivery", feature = "http")))]
mod imp {
    use std::{
        ffi::{OsStr, OsString},
        future::{Future, ready},
    };

    use uuid::Uuid;

    use super::SuiteLinkTraceError;

    #[derive(Clone, Copy, Debug)]
    pub(super) struct Seq;
    #[derive(Clone, Debug)]
    pub(super) struct Completer;

    pub(super) const fn env_dir() -> Option<OsString> {
        None
    }
    #[cfg(feature = "delivery")]
    pub(super) const fn outgoing() -> Option<String> {
        None
    }
    #[cfg(feature = "delivery")]
    pub(super) const fn observe(_: &str) {}
    #[cfg(all(feature = "http", feature = "delivery"))]
    pub(super) fn propagate(router: axum::Router) -> axum::Router {
        router
    }

    #[derive(Clone, Debug, Default)]
    pub(super) struct App;

    impl App {
        pub(super) const fn new(_: Option<&OsStr>, _: &str) -> Result<Self, SuiteLinkTraceError> {
            Ok(Self)
        }
        pub(super) fn finish(
            &self,
        ) -> impl Future<Output = Result<(), SuiteLinkTraceError>> + Send {
            ready(Ok(()))
        }
        pub(super) const fn step(&self) -> Seq {
            Seq
        }
        pub(super) fn request(
            &self,
            _: Seq,
            _: &'static str,
            _: &[u8; 32],
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }
        pub(super) fn prepared(
            &self,
            _: Seq,
            _: &[u8; 32],
            _: Uuid,
            _: bool,
        ) -> impl Future<Output = Completer> + Send {
            ready(Completer)
        }
        pub(super) fn exchanging<F: Future + Send>(
            &self,
            _: &Completer,
            exchange: F,
        ) -> impl Future<Output = F::Output> + Send {
            exchange
        }
        pub(super) fn exchanged(
            &self,
            _: Seq,
            _: Uuid,
            _: bool,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }
        pub(super) fn persisted(
            &self,
            _: Seq,
            _: &Completer,
            _: Uuid,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }
    }
}

#[cfg(all(feature = "trace-validation", feature = "delivery", feature = "http"))]
mod imp {
    use std::{
        collections::HashMap,
        ffi::{OsStr, OsString},
        fmt::Write as _,
        future::Future,
        sync::{Arc, Mutex, MutexGuard, PoisonError},
    };

    use baukit_trace::{
        LamportClock, SelectedTraceSink, TRACE_DIR_ENV, TraceRecord, TraceRun, TraceSink as _,
        report_lost_events, tracestate_clock, tracestate_with_clock,
    };
    use uuid::Uuid;

    use super::{
        SuiteLinkTraceError,
        protocol::{AUTHORIZER, INITIATOR},
    };

    const MODEL: &str = "SuiteLink";
    const EXCHANGE_MEMBER: &str = "baukitlink";
    const FIRST_LINK: &str = "Li";
    const OTHER_LINK: &str = "other";

    pub(super) type Seq = u64;

    tokio::task_local! {
        /// The request being served, or the exchange being sent.
        static HOP: Arc<Mutex<Hop>>;
    }

    #[derive(Debug, Default)]
    struct Hop {
        clock: u64,
        completer: Option<Completer>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(super) struct Completer {
        request: String,
        name: String,
    }

    impl Completer {
        fn parse(tracestate: &str) -> Option<Self> {
            let (request, name) = tracestate.split(',').map(str::trim).find_map(|member| {
                let (key, value) = member.split_once('=')?;
                (key == EXCHANGE_MEMBER).then_some(value)?.split_once('-')
            })?;
            Some(Self {
                request: request.to_owned(),
                name: name.to_owned(),
            })
        }

        fn member(&self) -> String {
            format!("{EXCHANGE_MEMBER}={}-{}", self.request, self.name)
        }
    }

    impl Hop {
        fn parse(tracestate: &str) -> Self {
            Self {
                clock: tracestate_clock(tracestate).unwrap_or_default(),
                completer: Completer::parse(tracestate),
            }
        }
    }

    fn with_hop<T>(read: impl FnOnce(&mut Hop) -> T) -> Option<T> {
        HOP.try_with(|hop| read(&mut locked(hop))).ok()
    }

    /// A panic of another holder leaves these states usable: a clock and request numbers.
    fn locked<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
        state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn env_dir() -> Option<OsString> {
        std::env::var_os(TRACE_DIR_ENV)
    }

    pub(super) fn outgoing() -> Option<String> {
        with_hop(|hop| {
            let member = hop.completer.as_ref().map(Completer::member);
            tracestate_with_clock(member.as_deref(), hop.clock)
        })
    }

    pub(super) fn observe(clock: &str) {
        let seen = tracestate_clock(clock).unwrap_or_default();
        with_hop(|hop| hop.clock = hop.clock.max(seen));
    }

    pub(super) fn propagate(router: axum::Router) -> axum::Router {
        router.layer(axum::middleware::from_fn(serve_hop))
    }

    async fn serve_hop(
        request: axum::extract::Request,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        const TRACESTATE: &str = "tracestate";
        let tracestate = request
            .headers()
            .get(TRACESTATE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let hop = Arc::new(Mutex::new(Hop::parse(tracestate)));
        let mut response = HOP.scope(Arc::clone(&hop), next.run(request)).await;
        let clock = locked(&hop).clock;
        if let Ok(value) = tracestate_with_clock(None, clock).parse() {
            response.headers_mut().insert(super::CLOCK_HEADER, value);
        }
        response
    }

    #[derive(Clone, Debug, Default)]
    pub(super) struct App(Option<Arc<Inner>>);

    #[derive(Debug)]
    struct Inner {
        sink: SelectedTraceSink,
        state: Mutex<State>,
    }

    #[derive(Debug, Default)]
    struct State {
        clock: LamportClock,
        requests: HashMap<String, Request>,
    }

    /// What this app saw of one link request.
    #[derive(Debug)]
    struct Request {
        first_link: Uuid,
        completers: usize,
    }

    impl State {
        fn request(&mut self, key: &str, link: Uuid) -> &mut Request {
            self.requests.entry(key.to_owned()).or_insert(Request {
                first_link: link,
                completers: 0,
            })
        }

        /// "Li" for the first link id of the request, "other" for any other.
        fn model_link(&mut self, key: &str, link: Uuid) -> &'static str {
            if self.request(key, link).first_link == link {
                FIRST_LINK
            } else {
                OTHER_LINK
            }
        }

        fn next_completer(&mut self, key: &str, link: Uuid) -> String {
            let request = self.request(key, link);
            request.completers = request.completers.saturating_add(1);
            format!("c{}", request.completers)
        }
    }

    impl Inner {
        fn state<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
            change(&mut locked(&self.state))
        }

        /// A clock at its end gives a `seq` the sink refuses and reports.
        fn observe(&self, seen: u64) -> u64 {
            self.state(|state| state.clock.observe(seen).unwrap_or(u64::MAX))
        }
    }

    fn request_key(state_hash: &[u8; 32]) -> String {
        state_hash.iter().fold(String::new(), |mut key, byte| {
            let _ = write!(key, "{byte:02x}");
            key
        })
    }

    impl App {
        pub(super) fn new(dir: Option<&OsStr>, process: &str) -> Result<Self, SuiteLinkTraceError> {
            let run = TraceRun::new(process, 0)
                .map_err(|_| SuiteLinkTraceError::Name(process.to_owned()))?;
            Ok(Self(Some(Arc::new(Inner {
                sink: SelectedTraceSink::from_dir(dir, run),
                state: Mutex::default(),
            }))))
        }

        pub(super) async fn finish(&self) -> Result<(), SuiteLinkTraceError> {
            match &self.0 {
                Some(inner) => inner
                    .sink
                    .finish()
                    .await
                    .map_err(|error| SuiteLinkTraceError::Write(error.to_string())),
                None => Ok(()),
            }
        }

        pub(super) fn step(&self) -> Seq {
            let Some(inner) = &self.0 else { return 0 };
            let seen = with_hop(|hop| hop.clock).unwrap_or_default();
            let seq = inner.observe(seen);
            with_hop(|hop| hop.clock = seq);
            seq
        }

        pub(super) async fn request(&self, seq: Seq, event: &'static str, state_hash: &[u8; 32]) {
            let Some(inner) = &self.0 else { return };
            let node = if event == "Start" {
                INITIATOR
            } else {
                AUTHORIZER
            };
            let request = request_key(state_hash);
            let record = TraceRecord::new(MODEL, node, event).arg("request", request);
            inner.sink.emit_with_seq(record, seq).await;
        }

        pub(super) async fn prepared(
            &self,
            seq: Seq,
            state_hash: &[u8; 32],
            link: Uuid,
            returned: bool,
        ) -> Completer {
            let request = request_key(state_hash);
            let Some(inner) = &self.0 else {
                return Completer {
                    request,
                    name: String::new(),
                };
            };
            let (name, result) = inner.state(|state| {
                (
                    state.next_completer(&request, link),
                    state.model_link(&request, link),
                )
            });
            let completer = Completer { request, name };
            let (request, name) = (completer.request.as_str(), completer.name.as_str());
            let record = TraceRecord::new(MODEL, INITIATOR, "CompletePrepare")
                .arg("request", request)
                .arg("c", name);
            let record = if returned {
                record.state("result", result)
            } else {
                record
            };
            inner.sink.emit_with_seq(record, seq).await;
            completer
        }

        pub(super) async fn exchanging<F: Future + Send>(
            &self,
            completer: &Completer,
            exchange: F,
        ) -> F::Output {
            let Some(inner) = &self.0 else {
                return exchange.await;
            };
            let hop = Arc::new(Mutex::new(Hop {
                clock: inner.state(|state| state.clock.now()),
                completer: Some(completer.clone()),
            }));
            let output = HOP.scope(Arc::clone(&hop), exchange).await;
            let seen = locked(&hop).clock;
            inner.observe(seen);
            output
        }

        pub(super) async fn exchanged(&self, seq: Seq, link: Uuid, ok: bool) {
            let Some(inner) = &self.0 else { return };
            let Some(Completer { request, name }) = with_hop(|hop| hop.completer.clone()).flatten()
            else {
                report_lost_events("SuiteLink got an exchange without its completer");
                return;
            };
            let link = inner.state(|state| state.model_link(&request, link));
            let record = TraceRecord::new(MODEL, AUTHORIZER, "ExchangeAtA")
                .arg("request", request)
                .arg("c", name)
                .state("link", link)
                .state("ok", ok);
            inner.sink.emit_with_seq(record, seq).await;
        }

        pub(super) async fn persisted(&self, seq: Seq, completer: &Completer, link: Uuid) {
            let Some(inner) = &self.0 else { return };
            let (request, name) = (completer.request.as_str(), completer.name.as_str());
            let result = inner.state(|state| state.model_link(request, link));
            let record = TraceRecord::new(MODEL, INITIATOR, "Persist")
                .arg("request", request)
                .arg("c", name)
                .state("result", result);
            inner.sink.emit_with_seq(record, seq).await;
        }
    }

    #[cfg(test)]
    mod tests {
        use uuid::Uuid;

        use super::{App, Completer, HOP, Hop};
        use crate::lost_events_output::{in_child, reported_by};

        #[tokio::test]
        async fn an_exchange_without_its_completer_is_reported()
        -> Result<(), Box<dyn std::error::Error>> {
            if in_child() {
                let dir = tempfile::tempdir()?;
                let app = App::new(Some(dir.path().as_os_str()), "authorizer")?;
                for completer in ["", "baukitlink=0a-c1"] {
                    let hop = std::sync::Arc::new(std::sync::Mutex::new(Hop::parse(completer)));
                    HOP.scope(hop, app.exchanged(1, Uuid::from_u128(1), true))
                        .await;
                }
                return Ok(());
            }
            let reported = reported_by(
                module_path!(),
                "an_exchange_without_its_completer_is_reported",
            )?;
            assert_eq!(
                reported,
                ["SuiteLink got an exchange without its completer"]
            );
            Ok(())
        }

        #[test]
        fn an_exchange_names_its_completer_in_tracestate() {
            let completer = Completer {
                request: "0a".to_owned(),
                name: "c2".to_owned(),
            };
            let hop = Hop::parse(&format!("baukit=lc:7,vendor=a,{}", completer.member()));
            assert_eq!(hop.clock, 7);
            assert_eq!(hop.completer, Some(completer));
            assert_eq!(Hop::parse("vendor=a").completer, None);
        }
    }
}

#[cfg(test)]
#[path = "link_protocol_tests.rs"]
mod protocol_tests;
