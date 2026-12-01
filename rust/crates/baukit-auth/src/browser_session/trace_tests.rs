//! F-11 in model shape: the BffSessionFamily trace test.
//!
//! Three tabs share one cookie jar and send refreshes one at a time through the
//! real router, store protocol and service. The IdP rotates on every refresh
//! and revokes the family when a rotated token comes back, like Keycloak's reuse
//! detection. A lost response is a request the browser aborts after the IdP
//! rotated; the jar keeps the old cookie. Each refresh logs the model steps the
//! driver observed: `Begin`, then `Replay`, or `IdpRefresh` and `CommitStore`.
//! With `BAUKIT_TRACE_DIR` set, every seed writes
//! `BffSessionFamily/bff_session_trace-<seed>.ndjson`, and
//! `models/trace-check.sh` checks it against `BffSessionFamilyTrace.tla`.
use std::sync::atomic::AtomicBool;

use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};

use super::*;

const MODEL: &str = "BffSessionFamily";
const TABS: [&str; 3] = ["t1", "t2", "t3"];
const SEEDS: u64 = 10;
const STEPS: usize = 30;
/// `MaxRows` in `BffSessionFamilyTrace.cfg`.
const MAX_ROWS: usize = 64;
/// How long a lost response keeps the IdP call in flight.
const IN_FLIGHT: Duration = Duration::from_millis(30);
const POLL: Duration = Duration::from_millis(2);
const SETTLE_POLLS: u32 = 100;

/// An IdP with one live refresh token per family, `refresh-<serial>`.
#[derive(Default)]
struct ReuseDetectingIdp {
    serial: StdMutex<u64>,
    revoked: AtomicBool,
    calls: AtomicUsize,
    slow: AtomicBool,
}

impl ReuseDetectingIdp {
    fn serial(&self) -> u64 {
        self.serial.lock().map(|serial| *serial).unwrap_or(u64::MAX)
    }

    fn tokens(serial: u64) -> TokenSet {
        TokenSet {
            access_token: Zeroizing::new(format!("access-{serial}")),
            expires_in: ACCESS_LIFETIME,
            refresh_token: Some(Zeroizing::new(format!("refresh-{serial}"))),
            refresh_expires_in: None,
            id_token: Some(Zeroizing::new(format!("id:{SUBJECT}"))),
        }
    }

    fn rotate(&self, refresh_token: &str) -> Result<TokenSet, IdpError> {
        let mut serial = self
            .serial
            .lock()
            .map_err(|_| IdpError::InvalidResponse("poisoned"))?;
        if self.revoked.load(Ordering::SeqCst) || refresh_token != format!("refresh-{serial}") {
            self.revoked.store(true, Ordering::SeqCst);
            return Err(IdpError::InvalidGrant);
        }
        *serial += 1;
        Ok(Self::tokens(*serial))
    }
}

impl IdentityProvider for ReuseDetectingIdp {
    fn exchange(
        &self,
        _code: &str,
        _code_verifier: &str,
        _redirect_uri: &str,
    ) -> impl Future<Output = Result<TokenSet, IdpError>> + Send {
        std::future::ready(Ok(Self::tokens(0)))
    }

    async fn refresh(&self, refresh_token: &str) -> Result<TokenSet, IdpError> {
        let rotated = self.rotate(refresh_token);
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.slow.load(Ordering::SeqCst) {
            tokio::time::sleep(IN_FLIGHT).await;
        }
        rotated
    }

    fn revoke(&self, _refresh_token: &str) -> impl Future<Output = Result<(), IdpError>> + Send {
        self.revoked.store(true, Ordering::SeqCst);
        std::future::ready(Ok(()))
    }

    fn subject(&self, id_token: &str) -> impl Future<Output = Result<String, IdpError>> + Send {
        std::future::ready(
            id_token
                .strip_prefix("id:")
                .map(str::to_owned)
                .ok_or(IdpError::InvalidResponse("bad id token")),
        )
    }

    fn end_session_url(&self, _id_token: Option<&str>) -> Option<String> {
        None
    }
}

#[tokio::test]
async fn bff_session_trace_matches_the_idp() -> TestResult {
    for seed in 1..=SEEDS {
        let sink = SelectedTraceSink::from_env(TraceRun::new("bff_session_trace", seed)?);
        Machine::new(seed, &sink).await?.run().await?;
        sink.finish().await?;
    }
    Ok(())
}

struct Machine<'a> {
    sink: &'a SelectedTraceSink,
    random: Random,
    app: Router,
    store: Arc<MemoryStore>,
    idp: Arc<ReuseDetectingIdp>,
    jar: String,
    /// The model's row number of the jar's cookie.
    cookie: usize,
    logged_out: bool,
}

impl<'a> Machine<'a> {
    async fn new(seed: u64, sink: &'a SelectedTraceSink) -> Result<Self, TestError> {
        let store = Arc::new(MemoryStore::default());
        let idp = Arc::new(ReuseDetectingIdp::default());
        let state = BrowserSessionState::from_parts(
            local_config()?.with_insecure_local_cookie(true),
            &http_options(&[WEB_ORIGIN])?,
            Arc::clone(&store),
            Arc::clone(&idp),
            Arc::new(FakeClock::new()),
            Arc::new(RecordingLimiter::default()),
        )?;
        let app = router(state);
        let response = send(&app, request("exchange", None, Some(&exchange_body()))?).await?;
        let jar = cookie_pair(&set_cookie(&response).ok_or("exchange set no cookie")?)?;
        Ok(Self {
            sink,
            random: Random(seed),
            app,
            store,
            idp,
            jar,
            cookie: 1,
            logged_out: false,
        })
    }

    async fn run(mut self) -> TestResult {
        for _ in 0..STEPS {
            if self.logged_out || self.rows().await >= MAX_ROWS - 1 {
                break;
            }
            let tab = TABS[self.random.below(TABS.len())];
            if self.random.below(4) == 0 {
                self.lost_refresh(tab).await?;
            } else {
                self.refresh(tab).await?;
            }
        }
        assert!(
            !self.logged_out,
            "seed {}: an honest browser was logged out",
            self.random.0
        );
        Ok(())
    }

    async fn rows(&self) -> usize {
        self.store.snapshot().await.len()
    }

    fn idp_cur(&self) -> Result<i64, TestError> {
        Ok(i64::try_from(self.idp.serial())? + 1)
    }

    async fn refresh(&mut self, tab: &str) -> TestResult {
        let rows = self.rows().await;
        let calls = self.idp.calls.load(Ordering::SeqCst);
        let response = refreshed_with(&self.app, &self.jar).await?;
        trace_event!(self.sink, model: MODEL, node: tab, event: "Begin",
            args: { tab: tab }, state: {});
        self.logged_out = response.status == StatusCode::UNAUTHORIZED;
        let logged_out = self.logged_out;
        if self.idp.calls.load(Ordering::SeqCst) == calls {
            let access = response.status == StatusCode::OK;
            trace_event!(self.sink, model: MODEL, node: tab, event: "Replay",
                args: { tab: tab }, state: { access: access, loggedOut: logged_out });
            return Ok(());
        }
        let idp_cur = self.idp_cur()?;
        trace_event!(self.sink, model: MODEL, node: tab, event: "IdpRefresh",
            args: { tab: tab }, state: { idpCur: idp_cur, loggedOut: logged_out });
        if logged_out {
            return Ok(());
        }
        if let Some(set_cookie) = response.set_cookie {
            self.jar = cookie_pair(&set_cookie)?;
            self.cookie = rows + 1;
        }
        self.trace_commit(tab, true).await
    }

    /// The browser gives up on the response once the IdP rotated.
    async fn lost_refresh(&mut self, tab: &str) -> TestResult {
        let rows = self.rows().await;
        let calls = self.idp.calls.load(Ordering::SeqCst);
        self.idp.slow.store(true, Ordering::SeqCst);
        let app = self.app.clone();
        let jar = self.jar.clone();
        let request = tokio::spawn(async move { refreshed_with(&app, &jar).await });
        trace_event!(self.sink, model: MODEL, node: tab, event: "Begin",
            args: { tab: tab }, state: {});
        let mut called = false;
        for _ in 0..SETTLE_POLLS {
            if request.is_finished() || self.idp.calls.load(Ordering::SeqCst) > calls {
                called = self.idp.calls.load(Ordering::SeqCst) > calls;
                break;
            }
            tokio::time::sleep(POLL).await;
        }
        request.abort();
        let finished = request.await;
        self.idp.slow.store(false, Ordering::SeqCst);
        if !called {
            let response =
                finished.map_err(|error| format!("replay request failed: {error}"))??;
            self.logged_out = response.status == StatusCode::UNAUTHORIZED;
            let (access, logged_out) = (response.status == StatusCode::OK, self.logged_out);
            trace_event!(self.sink, model: MODEL, node: tab, event: "Replay",
                args: { tab: tab }, state: { access: access, loggedOut: logged_out });
            return Ok(());
        }
        let idp_cur = self.idp_cur()?;
        let logged_out = self.idp.revoked.load(Ordering::SeqCst);
        self.logged_out = logged_out;
        trace_event!(self.sink, model: MODEL, node: tab, event: "IdpRefresh",
            args: { tab: tab }, state: { idpCur: idp_cur, loggedOut: logged_out });
        if logged_out {
            return Ok(());
        }
        for _ in 0..SETTLE_POLLS {
            if self.rows().await > rows {
                break;
            }
            tokio::time::sleep(POLL).await;
        }
        self.trace_commit(tab, false).await
    }

    async fn trace_commit(&self, tab: &str, delivered: bool) -> TestResult {
        let nrows = i64::try_from(self.rows().await)?;
        let cookie = i64::try_from(self.cookie)?;
        trace_event!(self.sink, model: MODEL, node: tab, event: "CommitStore",
            args: { tab: tab, delivered: delivered }, state: { nrows: nrows, cookie: cookie });
        Ok(())
    }
}

async fn refreshed_with(app: &Router, cookie: &str) -> Result<Refreshed, TestError> {
    let response = send(app, request("refresh", Some(cookie), None)?).await?;
    Ok(Refreshed {
        status: response.status(),
        set_cookie: set_cookie(&response),
        retry_after: None,
        body: Value::Null,
    })
}

struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }
}
