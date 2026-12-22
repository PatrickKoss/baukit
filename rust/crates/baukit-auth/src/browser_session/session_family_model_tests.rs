//! BffSessionFamily as a proptest state machine on PostgreSQL.
//!
//! An honest browser with one cookie jar refreshes through the real router,
//! service and PostgreSQL store. The IdP rotates on every refresh and revokes
//! the family when a rotated token comes back. Transitions are a refresh, a
//! lost refresh (the browser drops the response once the IdP rotated, so the
//! jar keeps its cookie) and a clock step. A reference model of the family's
//! rows predicts each response and the rows after it: one live head while the
//! family lives, a grace replay within ten seconds of the last rotation, a recovered
//! head past the grace window and within the lost-response cap, however many
//! responses got lost in a row, and a revoked family after that. A failure shrinks to the shortest diverging sequence.
//!
//! The store and the IdP port are crate-private, so the model lives beside the
//! unit tests. With `--features trace-validation` and `BAUKIT_TRACE_DIR` set,
//! the service writes `BffSessionFamily/bff_session_model_<case>-0.ndjson` for
//! every case, and `models/trace-check.sh` checks it.
use std::{cell::Cell, sync::atomic::AtomicBool};

use proptest::{
    prelude::*,
    test_runner::{Config, TestCaseError, TestError as RunError, TestRunner},
};
use proptest_state_machine::ReferenceStateMachine;
use sqlx::PgPool;
use tracing::Instrument;

use super::{
    super::SessionTrace,
    super::ring_tests::{migrations, postgres_store},
    *,
};

const STEPS: usize = 24;
const CASES: u32 = 12;
const GRACE_SECONDS: i64 = 10;
const LOST_RESPONSE_CAP_SECONDS: i64 = 300;
const WAITS: [i64; 4] = [5, 30, 150, 400];
const POLL: Duration = Duration::from_millis(5);
const SETTLE_POLLS: u32 = 400;
const IN_FLIGHT: Duration = Duration::from_millis(30);

/// One live refresh token per family, `refresh-<serial>`; a stale one revokes the family.
#[derive(Default)]
struct RotatingIdp {
    serial: StdMutex<u64>,
    revoked: AtomicBool,
    calls: AtomicUsize,
    slow: AtomicBool,
}

impl RotatingIdp {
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

impl IdentityProvider for RotatingIdp {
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

#[derive(Clone, Copy, Debug)]
enum Transition {
    Refresh,
    LostRefresh,
    Wait(i64),
}

/// A row of the family: when it was created and its grace deadline, in seconds.
#[derive(Clone, Copy, Debug)]
struct Row {
    created: i64,
    grace_until: Option<i64>,
}

/// What the browser sees: the status, whether a cookie came back, or nothing for a dropped response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    Nothing,
    Response { ok: bool, cookie: bool },
}

#[derive(Clone, Debug)]
struct Model {
    now: i64,
    rows: Vec<Row>,
    cookie: usize,
    revoked: bool,
    seen: Seen,
}

/// How the service answers the jar's cookie.
enum Answer {
    Rotate,
    Grace,
    Revoke,
}

impl Model {
    fn head(&self) -> usize {
        self.rows.len().saturating_sub(1)
    }

    fn answer(&self) -> Answer {
        if self.cookie == self.head() {
            return Answer::Rotate;
        }
        let grace_until = self.rows.last().and_then(|head| head.grace_until);
        let replaced_at = self.rows.get(self.cookie + 1).map(|row| row.created);
        if grace_until.is_some_and(|until| self.now <= until) {
            Answer::Grace
        } else if replaced_at.is_some_and(|at| self.now <= at + LOST_RESPONSE_CAP_SECONDS) {
            Answer::Rotate
        } else {
            Answer::Revoke
        }
    }

    fn refresh(&mut self, delivered: bool) -> Seen {
        if self.revoked {
            return Seen::Response {
                ok: false,
                cookie: false,
            };
        }
        match self.answer() {
            Answer::Rotate => {
                self.rows.push(Row {
                    created: self.now,
                    grace_until: Some(self.now + GRACE_SECONDS),
                });
                if !delivered {
                    return Seen::Nothing;
                }
                self.cookie = self.head();
                Seen::Response {
                    ok: true,
                    cookie: true,
                }
            }
            Answer::Grace => Seen::Response {
                ok: true,
                cookie: false,
            },
            Answer::Revoke => {
                self.revoked = true;
                Seen::Response {
                    ok: false,
                    cookie: false,
                }
            }
        }
    }
}

struct Family;

impl ReferenceStateMachine for Family {
    type State = Model;
    type Transition = Transition;

    fn init_state() -> BoxedStrategy<Model> {
        Just(Model {
            now: 0,
            rows: vec![Row {
                created: 0,
                grace_until: None,
            }],
            cookie: 0,
            revoked: false,
            seen: Seen::Nothing,
        })
        .boxed()
    }

    fn transitions(_: &Model) -> BoxedStrategy<Transition> {
        prop_oneof![
            3 => Just(Transition::Refresh),
            1 => Just(Transition::LostRefresh),
            2 => prop::sample::select(WAITS.to_vec()).prop_map(Transition::Wait),
        ]
        .boxed()
    }

    fn apply(mut model: Model, transition: &Transition) -> Model {
        model.seen = match *transition {
            Transition::Refresh => model.refresh(true),
            Transition::LostRefresh => model.refresh(false),
            Transition::Wait(seconds) => {
                model.now += seconds;
                Seen::Nothing
            }
        };
        model
    }
}

struct Browser {
    app: Router,
    idp: Arc<RotatingIdp>,
    clock: Arc<FakeClock>,
    pool: PgPool,
    jar: String,
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn session_family_matches_the_model() -> TestResult {
    let migrations = migrations()?;
    let fixture = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let runtime = tokio::runtime::Handle::current();
    let outcome = tokio::task::spawn_blocking(move || {
        let case = Cell::new(0_u64);
        let mut runner = TestRunner::new(Config {
            cases: CASES,
            failure_persistence: None,
            ..Config::default()
        });
        runner
            .run(
                &Family::sequential_strategy(1..=STEPS),
                |(model, transitions, seen)| {
                    case.set(case.get() + 1);
                    runtime.block_on(run_case(&pool, case.get(), model, &transitions, seen))
                },
            )
            .map_err(|error| match error {
                RunError::Fail(reason, (_, transitions, _)) => {
                    format!("{reason}\nminimal sequence: {transitions:?}")
                }
                RunError::Abort(reason) => reason.to_string(),
            })
    })
    .await?;
    drop(fixture);
    Ok(outcome?)
}

async fn run_case(
    pool: &PgPool,
    case: u64,
    mut model: Model,
    transitions: &[Transition],
    seen: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
) -> Result<(), TestCaseError> {
    let trace = SessionTrace::from_env(&format!("bff_session_model_{case}")).map_err(fail)?;
    let mut browser = Browser::new(pool, trace.clone()).await.map_err(fail)?;
    for (step, transition) in transitions.iter().enumerate() {
        if let Some(seen) = &seen {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        model = Family::apply(model, transition);
        let checked = browser.step(*transition, &model).await;
        checked.map_err(|error| fail(format!("step {step} {transition:?}: {error}")))?;
    }
    #[cfg(feature = "trace-validation")]
    trace.finish().await.map_err(fail)?;
    Ok(())
}

fn fail(error: impl std::fmt::Display) -> TestCaseError {
    TestCaseError::fail(error.to_string())
}

impl Browser {
    async fn new(pool: &PgPool, trace: SessionTrace) -> Result<Self, TestError> {
        sqlx::query("DELETE FROM baukit_auth_browser_sessions")
            .execute(pool)
            .await?;
        let idp = Arc::new(RotatingIdp::default());
        let clock = Arc::new(FakeClock::new());
        let state = BrowserSessionState::from_parts(
            local_config()?.with_insecure_local_cookie(true),
            &http_options(&[WEB_ORIGIN])?,
            Arc::new(postgres_store(pool).await?),
            Arc::clone(&idp),
            Arc::clone(&clock),
            Arc::new(RecordingLimiter::default()),
        )?
        .with_trace(trace)?;
        let app = router(state);
        let response = send(&app, request("exchange", None, Some(&exchange_body()))?).await?;
        let jar = cookie_pair(&set_cookie(&response).ok_or("exchange set no cookie")?)?;
        Ok(Self {
            app,
            idp,
            clock,
            pool: pool.clone(),
            jar,
        })
    }

    async fn step(&mut self, transition: Transition, model: &Model) -> TestResult {
        let seen = match transition {
            Transition::Refresh => self.refresh().await?,
            Transition::LostRefresh => self.lost_refresh(model.rows.len()).await?,
            Transition::Wait(seconds) => {
                self.clock.advance(SignedDuration::from_secs(seconds));
                Seen::Nothing
            }
        };
        if seen != model.seen {
            return Err(format!("browser saw {seen:?}, model {:?}", model.seen).into());
        }
        self.check_rows(model).await
    }

    async fn refresh(&mut self) -> Result<Seen, TestError> {
        let response = send(&self.app, request("refresh", Some(&self.jar), None)?).await?;
        let cookie = set_cookie(&response).filter(|cookie| !cookie.contains("Max-Age=0"));
        let ok = response.status() == StatusCode::OK;
        if let Some(cookie) = &cookie {
            self.jar = cookie_pair(cookie)?;
        }
        Ok(Seen::Response {
            ok,
            cookie: cookie.is_some(),
        })
    }

    /// Drops the response once the IdP rotated and waits for the detached commit.
    async fn lost_refresh(&self, rows: usize) -> Result<Seen, TestError> {
        let calls = self.idp.calls.load(Ordering::SeqCst);
        self.idp.slow.store(true, Ordering::SeqCst);
        let (app, jar) = (self.app.clone(), self.jar.clone());
        let request = tokio::spawn(
            async move { send(&app, request("refresh", Some(&jar), None)?).await }
                .in_current_span(),
        );
        for _ in 0..SETTLE_POLLS {
            if request.is_finished() || self.idp.calls.load(Ordering::SeqCst) > calls {
                break;
            }
            tokio::time::sleep(POLL).await;
        }
        let called = self.idp.calls.load(Ordering::SeqCst) > calls;
        if called {
            request.abort();
        }
        let finished = request.await;
        self.idp.slow.store(false, Ordering::SeqCst);
        if !called {
            let response = finished??;
            return Ok(Seen::Response {
                ok: response.status() == StatusCode::OK,
                cookie: set_cookie(&response).is_some_and(|cookie| !cookie.contains("Max-Age=0")),
            });
        }
        for _ in 0..SETTLE_POLLS {
            if self.row_count().await? >= rows {
                break;
            }
            tokio::time::sleep(POLL).await;
        }
        Ok(Seen::Nothing)
    }

    /// The rows without the reservation of a running rotation.
    async fn row_count(&self) -> Result<usize, TestError> {
        let rows: Vec<(Uuid, Option<Uuid>)> =
            sqlx::query_as("SELECT id, rotated_to FROM baukit_auth_browser_sessions")
                .fetch_all(&self.pool)
                .await?;
        let reserves = |(id, head): &&(Uuid, Option<Uuid>)| {
            head.is_some_and(|head| crypto::reservation_id(head) == *id)
        };
        Ok(rows.len() - rows.iter().filter(reserves).count())
    }

    /// The row count, the live heads and the revoked rows must match the model.
    async fn check_rows(&self, model: &Model) -> TestResult {
        let (rows, heads, revoked): (i64, i64, i64) = sqlx::query_as(
            "SELECT count(*), \
             count(*) FILTER (WHERE rotated_to IS NULL AND revoked_at IS NULL), \
             count(*) FILTER (WHERE revoked_at IS NOT NULL) \
             FROM baukit_auth_browser_sessions",
        )
        .fetch_one(&self.pool)
        .await?;
        let found = (usize::try_from(rows)?, heads, revoked > 0);
        let expected = (model.rows.len(), i64::from(!model.revoked), model.revoked);
        if found != expected {
            return Err(
                format!("rows, live heads, revoked: store {found:?}, model {expected:?}").into(),
            );
        }
        Ok(())
    }
}
