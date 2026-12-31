//! M-04 in model shape: the SuiteLink trace test.
//!
//! The initiator `alpha` and the authorizer `beta` each run the real link
//! service on their own PostgreSQL. Alpha's peer port is [`GatedPeer`]: every
//! exchange waits at a gate, then calls beta's `exchange` in process, and may
//! report a timeout after beta committed. Two completers call `complete` for
//! one request. The driver lets one completer run at a time up to the gate or
//! to its answer, so each logged step is the one that ran. An exchange that
//! beta answered runs on into `persist_completed` before the next step. With
//! `BAUKIT_TRACE_DIR` set, every seed writes `SuiteLink/link_trace-<seed>.ndjson`,
//! and `models/trace-check.sh` checks it against `SuiteLinkTrace.tla`.
use std::sync::OnceLock;

use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

use super::*;

const MODEL: &str = "SuiteLink";
const COMPLETERS: [&str; 2] = ["c1", "c2"];
const SEEDS: u64 = 6;

/// What the driver tells a waiting exchange.
pub(super) struct Go {
    delivered: bool,
    answered: oneshot::Sender<bool>,
}

/// An exchange waiting at the gate, with the initiator link id it carries.
pub(super) struct Arrival {
    link: Uuid,
    go: oneshot::Sender<Go>,
}

pub(super) struct GatedPeer {
    authorizer: OnceLock<SuiteLinkService>,
    arrivals: mpsc::UnboundedSender<Arrival>,
}

impl GatedPeer {
    pub(super) async fn exchange(
        &self,
        request: &ExchangeRequest,
    ) -> Result<ExchangeResponse, SuitePeerError> {
        let (go, gate) = oneshot::channel();
        self.arrivals
            .send(Arrival {
                link: request.initiator_link_id,
                go,
            })
            .map_err(|_| SuitePeerError::Transport)?;
        let go = gate.await.map_err(|_| SuitePeerError::Transport)?;
        let authorizer = self.authorizer.get().ok_or(SuitePeerError::Transport)?;
        let answer = authorizer.exchange(request.clone(), Timestamp::now()).await;
        let _ = go.answered.send(answer.is_ok());
        if !go.delivered {
            return Err(SuitePeerError::Timeout);
        }
        answer.map_err(|_| SuitePeerError::Rejected {
            status: 422,
            code: "code_invalid".to_owned(),
        })
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn suite_link_trace_matches_the_protocol() -> TestResult {
    let alpha_db = common::postgres_database().await?;
    let beta_db = common::postgres_database().await?;
    for seed in 1..=SEEDS {
        let sink = SelectedTraceSink::from_env(TraceRun::new("link_trace", seed)?);
        Machine::new(seed, &sink, &alpha_db.pool, &beta_db.pool)
            .await?
            .run()
            .await?;
        sink.finish().await?;
    }
    Ok(())
}

enum Completer {
    Idle,
    Prepared {
        arrival: Arrival,
        task: JoinHandle<Result<SuiteLink, SuiteServiceError>>,
        timed_out: bool,
    },
    Done,
}

struct Machine<'a> {
    sink: &'a SelectedTraceSink,
    random: Random,
    alpha: Arc<SuiteLinkService>,
    arrivals: mpsc::UnboundedReceiver<Arrival>,
    user: SuiteUser,
    request: Uuid,
    code: String,
    link: Option<Uuid>,
    completers: Vec<Completer>,
}

fn suite_user(id: Uuid) -> SuiteUser {
    SuiteUser {
        id,
        suite_subject: None,
        display_name: None,
    }
}

impl<'a> Machine<'a> {
    async fn new(
        seed: u64,
        sink: &'a SelectedTraceSink,
        alpha_pool: &PgPool,
        beta_pool: &PgPool,
    ) -> Result<Self, Box<dyn Error>> {
        let (arrivals_tx, arrivals) = mpsc::unbounded_channel();
        let peer = Arc::new(GatedPeer {
            authorizer: OnceLock::new(),
            arrivals: arrivals_tx,
        });
        let alpha = SuiteLinkService::new(make_context_with(
            alpha_pool,
            registry("alpha", "beta", 12350, 12351),
            TestPeer::Gated(Arc::clone(&peer)),
        ));
        let beta = SuiteLinkService::new(make_context(
            beta_pool,
            registry("beta", "alpha", 12351, 12350),
        ));
        let initiator = suite_user(user(alpha_pool, "initiator").await?);
        let started = alpha
            .start(
                initiator.clone(),
                LinkStartRequest {
                    peer_app: "beta".to_owned(),
                    return_url: "http://127.0.0.1:12350/suite/linked".to_owned(),
                    state_nonce: "nonce".to_owned(),
                },
                Timestamp::now(),
            )
            .in_system_scope()
            .await?;
        trace_event!(sink, model: MODEL, node: "alpha", event: "Start", args: {}, state: {});
        let authorized = beta
            .authorize(
                suite_user(user(beta_pool, "authorizer").await?),
                AuthorizationRequest {
                    client: "alpha".to_owned(),
                    state: query(&started.authorize_url, "state"),
                    code_challenge: query(&started.authorize_url, "code_challenge"),
                    hint: None,
                    automatic: false,
                },
                Timestamp::now(),
            )
            .in_system_scope()
            .await?;
        trace_event!(sink, model: MODEL, node: "beta", event: "Authorize", args: {}, state: {});
        peer.authorizer
            .set(beta)
            .map_err(|_| "authorizer set twice")?;
        Ok(Self {
            sink,
            random: Random(seed),
            alpha: Arc::new(alpha),
            arrivals,
            user: initiator,
            request: started.request_id,
            code: query(&authorized.redirect_url, "code"),
            link: None,
            completers: COMPLETERS.iter().map(|_| Completer::Idle).collect(),
        })
    }

    async fn run(mut self) -> TestResult {
        while let Some(index) = self.pick() {
            match std::mem::replace(&mut self.completers[index], Completer::Done) {
                Completer::Idle => self.prepare(index).await?,
                Completer::Prepared {
                    arrival,
                    task,
                    timed_out,
                } => self.exchange(index, arrival, task, timed_out).await?,
                Completer::Done => {}
            }
        }
        trace_event!(self.sink, model: MODEL, node: "alpha", event: "Settled", args: {}, state: {});
        Ok(())
    }

    fn pick(&mut self) -> Option<usize> {
        let open: Vec<usize> = (0..self.completers.len())
            .filter(|index| !matches!(self.completers[*index], Completer::Done))
            .collect();
        let choice = self.random.below(open.len().max(1));
        open.get(choice).copied()
    }

    /// "Li" for the link id the first exchange carried, "other" for any other.
    fn model_link(&mut self, link: Uuid) -> &'static str {
        match self.link {
            None => {
                self.link = Some(link);
                "Li"
            }
            Some(first) if first == link => "Li",
            Some(_) => "other",
        }
    }

    fn model_result(&mut self, answer: &Result<SuiteLink, SuiteServiceError>) -> &'static str {
        match answer {
            Ok(link) => self.model_link(link.id),
            Err(_) => "none",
        }
    }

    /// Runs `complete` until it waits at the gate or answers without one.
    async fn prepare(&mut self, index: usize) -> TestResult {
        let name = COMPLETERS[index];
        let alpha = Arc::clone(&self.alpha);
        let (user, request, code) = (self.user.clone(), self.request, self.code.clone());
        let mut task = tokio::spawn(async move {
            alpha
                .complete(user, request, code, Timestamp::now())
                .in_system_scope()
                .await
        });
        tokio::select! {
            biased;
            Some(arrival) = self.arrivals.recv() => {
                trace_event!(self.sink, model: MODEL, node: name, event: "CompletePrepare",
                    args: { c: name }, state: {});
                self.completers[index] = Completer::Prepared { arrival, task, timed_out: false };
            }
            answer = &mut task => {
                let result = self.model_result(&answer?);
                trace_event!(self.sink, model: MODEL, node: name, event: "CompletePrepare",
                    args: { c: name }, state: { result: result });
            }
        }
        Ok(())
    }

    /// Opens the gate. `exchange_with_peer` retries a timeout once, so only a
    /// first call may time out.
    async fn exchange(
        &mut self,
        index: usize,
        arrival: Arrival,
        task: JoinHandle<Result<SuiteLink, SuiteServiceError>>,
        timed_out: bool,
    ) -> TestResult {
        let name = COMPLETERS[index];
        let delivered = timed_out || self.random.below(3) != 0;
        let link = self.model_link(arrival.link);
        let (answered, answer) = oneshot::channel();
        arrival
            .go
            .send(Go {
                delivered,
                answered,
            })
            .map_err(|_| "the exchange left the gate")?;
        let ok = answer.await?;
        trace_event!(self.sink, model: MODEL, node: name, event: "ExchangeAtA",
            args: { c: name }, state: { delivered: delivered, link: link, ok: ok });
        if !delivered {
            let arrival = self
                .arrivals
                .recv()
                .await
                .ok_or("no retry reached the gate")?;
            if !ok {
                // The model ends this completer here; the code's retry is rejected too.
                let (answered, _) = oneshot::channel();
                let go = Go {
                    delivered: true,
                    answered,
                };
                arrival.go.send(go).map_err(|_| "the retry left the gate")?;
                let _ = task.await?;
                return Ok(());
            }
            self.completers[index] = Completer::Prepared {
                arrival,
                task,
                timed_out: true,
            };
            return Ok(());
        }
        let answer = task.await?;
        if ok {
            let result = self.model_result(&answer);
            trace_event!(self.sink, model: MODEL, node: name, event: "Persist",
                args: { c: name }, state: { result: result });
        }
        Ok(())
    }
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
