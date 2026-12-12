//! ErasureSaga trace events (`models/ErasureSaga`).
//!
//! [`ErasureTrace`] is what the store, the erase request, its inline attempt,
//! the identity worker and guarded product writes emit through. Without the
//! `trace-validation` feature every method is a no-op and [`ErasureTrace`]
//! holds nothing.
//!
//! Every line goes to `baukit_trace_events` with a `seq` from
//! `baukit_trace_seq`, so lines from the api, the worker and baukit-auth's
//! `Login` merge into one order. A step that commits a change inserts its line
//! in that transaction: a rolled-back erase leaves no line, which the model
//! sees as an erase that never started. Every line carries the subject in
//! `args.subject`, which `ErasureSagaTrace.project` splits on.
//!
//! The deleters classify the provider's answer in [`observe_deletion_status`].
//! It records the answer the status and body make, so the trace shows a bare
//! `404` as `404other` even when a deleter accepts it.

use crate::IdentityDeletionError;
use crate::kernel::{DeletionAnswer, deletion_answer, deletion_status_outcome};

use baukit_trace::protocol_event;

pub(crate) use imp::observing;

const MODEL: &str = "ErasureSaga";

/// The ErasureSaga trace output of one process. Attach it with
/// [`crate::PostgresErasureStore::with_trace`].
///
/// Without the `trace-validation` feature it is empty and changes nothing.
#[derive(Clone, Debug, Default)]
pub struct ErasureTrace(imp::Tracer);

impl ErasureTrace {
    /// A trace that writes nothing.
    #[must_use]
    pub const fn disabled() -> Self {
        Self(imp::Tracer::none())
    }

    /// With the `trace-validation` feature and `BAUKIT_TRACE_DIR` set, inserts
    /// every ErasureSaga line into `baukit_trace_events` under `process`. Name
    /// each process uniquely, because processes share the table. Otherwise the
    /// trace writes nothing.
    ///
    /// # Errors
    /// [`crate::ErasureError::Configuration`] when the feature is on and
    /// `process` is not ASCII letters, digits, `_` and `-`.
    pub fn from_env(process: &str) -> Result<Self, crate::ErasureError> {
        imp::Tracer::from_env(process).map(Self)
    }

    /// Writes through `sink`, whose run names the process.
    #[cfg(feature = "trace-validation")]
    #[must_use]
    pub fn from_sink(sink: baukit_trace::SelectedTraceSink) -> Self {
        Self(imp::Tracer::from_sink(sink))
    }

    pub(crate) const fn tracer(&self) -> &imp::Tracer {
        &self.0
    }
}

/// Classifies a provider's answer like [`deletion_status_outcome`] and records
/// the answer for the trace. Deleters call this, not the kernel.
///
/// # Errors
/// The errors of [`deletion_status_outcome`].
pub fn observe_deletion_status(
    status: u16,
    body_says_missing: bool,
) -> Result<(), IdentityDeletionError> {
    observe_deletion_status_with(status, body_says_missing, deletion_status_outcome)
}

/// [`observe_deletion_status`] with another classification, so a test can
/// run an older deleter against the trace spec.
///
/// # Errors
/// What `classify` returns.
pub fn observe_deletion_status_with(
    status: u16,
    body_says_missing: bool,
    classify: fn(u16, bool) -> Result<(), IdentityDeletionError>,
) -> Result<(), IdentityDeletionError> {
    imp::record_answer(deletion_answer(status, body_says_missing));
    classify(status, body_says_missing)
}

/// The answer the deleter recorded, or the one its result implies. `None`
/// when no request reached the provider.
pub(crate) const fn answer_of(
    recorded: Option<DeletionAnswer>,
    result: &Result<(), IdentityDeletionError>,
) -> Option<DeletionAnswer> {
    if recorded.is_some() {
        return recorded;
    }
    match result {
        Ok(()) => Some(DeletionAnswer::Deleted),
        Err(IdentityDeletionError::Retryable) => Some(DeletionAnswer::Retryable),
        Err(IdentityDeletionError::Permanent) => Some(DeletionAnswer::Rejected),
        Err(IdentityDeletionError::Unavailable { .. }) => None,
    }
}

/// The saga state a line logs: `op` and `job` as the model names them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Saga {
    op: &'static str,
    job: &'static str,
}

impl Saga {
    pub(crate) const PENDING: Self = Self {
        op: "pending",
        job: "pending",
    };
    pub(crate) const COMPLETED: Self = Self {
        op: "completed",
        job: "done",
    };
    pub(crate) const FAILED: Self = Self {
        op: "failed",
        job: "failed",
    };
}

/// One model step.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Event {
    EraseLock,
    EraseProduct,
    EraseCommit,
    /// `state` is `None` when the inline attempt found its job claimed.
    Inline {
        answer: DeletionAnswer,
        state: Option<Saga>,
    },
    Claim {
        attempts: u32,
    },
    WorkerDelete {
        answer: DeletionAnswer,
        state: Saga,
    },
    RequestGuarded,
    RequestRejected,
}

impl Event {
    pub(crate) const fn erase_lock() -> Self {
        Self::EraseLock
    }
    pub(crate) const fn erase_product() -> Self {
        Self::EraseProduct
    }
    pub(crate) const fn erase_commit() -> Self {
        Self::EraseCommit
    }
    pub(crate) const fn inline(answer: DeletionAnswer, state: Option<Saga>) -> Self {
        Self::Inline { answer, state }
    }
    pub(crate) const fn claim(attempts: u32) -> Self {
        Self::Claim { attempts }
    }
    pub(crate) const fn worker_delete(answer: DeletionAnswer, state: Saga) -> Self {
        Self::WorkerDelete { answer, state }
    }
    pub(crate) const fn request_guarded() -> Self {
        Self::RequestGuarded
    }
    pub(crate) const fn request_rejected() -> Self {
        Self::RequestRejected
    }
}

impl Event {
    /// The model node of the step: a role, never a subject.
    const fn node(self) -> &'static str {
        match self {
            Self::EraseLock | Self::EraseProduct | Self::EraseCommit => "erase",
            Self::Inline { .. } => "inline",
            Self::Claim { .. } | Self::WorkerDelete { .. } => "worker",
            Self::RequestGuarded | Self::RequestRejected => "request",
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::EraseLock => "EraseLock",
            Self::EraseProduct => "EraseProduct",
            Self::EraseCommit => "EraseCommit",
            Self::Inline { .. } => "Inline",
            Self::Claim { .. } => "Claim",
            Self::WorkerDelete { .. } => "WorkerDelete",
            Self::RequestGuarded => "RequestGuarded",
            Self::RequestRejected => "RequestRejected",
        }
    }
}

/// The always-on half of every ErasureSaga step: one `baukit::protocol` span
/// event with the provider's answer and the saga state, never the subject.
pub(crate) fn protocol(event: Event) {
    let (node, name) = (event.node(), event.name());
    match event {
        Event::EraseCommit => {
            protocol_event!(MODEL, node, name, { job: Saga::PENDING.job, op: Saga::PENDING.op });
        }
        Event::Inline {
            answer,
            state: Some(state),
        }
        | Event::WorkerDelete { answer, state } => {
            protocol_event!(MODEL, node, name, {
                answer: answer.model_name(), job: state.job, op: state.op
            });
        }
        Event::Inline {
            answer,
            state: None,
        } => {
            protocol_event!(MODEL, node, name, { answer: answer.model_name() });
        }
        Event::Claim { attempts } => {
            protocol_event!(MODEL, node, name, { attempts: attempts });
        }
        Event::EraseLock | Event::EraseProduct | Event::RequestGuarded | Event::RequestRejected => {
            protocol_event!(MODEL, node, name);
        }
    }
}

#[cfg(not(feature = "trace-validation"))]
mod imp {
    use std::future::{Future, ready};

    use sqlx::{PgConnection, PgPool};

    use super::{Event, protocol};
    use crate::{ErasureError, kernel::DeletionAnswer};

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Tracer;

    pub(super) const fn record_answer(_answer: DeletionAnswer) {}

    /// Without the feature no answer is recorded.
    pub(crate) async fn observing<F: Future>(future: F) -> (F::Output, Option<DeletionAnswer>) {
        (future.await, None)
    }

    impl Tracer {
        pub(crate) const fn none() -> Self {
            Self
        }

        pub(crate) const fn from_env(_process: &str) -> Result<Self, ErasureError> {
            Ok(Self)
        }

        pub(crate) fn prepare(
            &self,
            _pool: &PgPool,
        ) -> impl Future<Output = Result<(), ErasureError>> + Send {
            ready(Ok(()))
        }

        pub(crate) fn emit(
            &self,
            _conn: &mut PgConnection,
            _subject: &str,
            event: Event,
        ) -> impl Future<Output = Result<(), ErasureError>> + Send {
            protocol(event);
            ready(Ok(()))
        }

        pub(crate) fn emit_on(
            &self,
            _pool: &PgPool,
            _subject: &str,
            event: Event,
        ) -> impl Future<Output = Result<(), ErasureError>> + Send {
            protocol(event);
            ready(Ok(()))
        }
    }
}

#[cfg(feature = "trace-validation")]
mod imp {
    use std::{cell::Cell, future::Future, sync::Arc};

    use baukit_trace::{
        SelectedTraceSink, TraceError, TraceRecord, TraceRun, database::DatabaseTrace,
    };
    use sqlx::{PgConnection, PgPool};

    use super::{Event, MODEL, Saga, protocol};
    use crate::{ErasureError, kernel::DeletionAnswer};

    tokio::task_local! {
        static ANSWER: Cell<Option<DeletionAnswer>>;
    }

    pub(super) fn record_answer(answer: DeletionAnswer) {
        // Outside `observing` nobody reads the answer.
        let _ignored = ANSWER.try_with(|slot| slot.set(Some(answer)));
    }

    /// Runs `future` and returns the answer a deleter recorded inside it.
    pub(crate) async fn observing<F: Future>(future: F) -> (F::Output, Option<DeletionAnswer>) {
        ANSWER
            .scope(Cell::new(None), async {
                let output = future.await;
                (output, ANSWER.with(Cell::get))
            })
            .await
    }

    fn erasure_error(error: TraceError) -> ErasureError {
        match error {
            TraceError::Database(error) => ErasureError::Database(error),
            _ => ErasureError::Configuration,
        }
    }

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Tracer(Option<Arc<DatabaseTrace>>);

    impl Tracer {
        pub(crate) const fn none() -> Self {
            Self(None)
        }

        pub(crate) fn from_env(process: &str) -> Result<Self, ErasureError> {
            let run = TraceRun::new(process, 0).map_err(|_| ErasureError::Configuration)?;
            Ok(Self::from_sink(SelectedTraceSink::from_env(run)))
        }

        pub(crate) fn from_sink(sink: SelectedTraceSink) -> Self {
            Self(Some(Arc::new(DatabaseTrace::new(sink))))
        }

        pub(crate) async fn prepare(&self, pool: &PgPool) -> Result<(), ErasureError> {
            match self.0.as_deref() {
                Some(trace) => trace.prepare(pool).await.map_err(erasure_error),
                None => Ok(()),
            }
        }

        /// Inserts the line on `conn`, in the transaction of the step's change.
        pub(crate) async fn emit(
            &self,
            conn: &mut PgConnection,
            subject: &str,
            event: Event,
        ) -> Result<(), ErasureError> {
            protocol(event);
            self.record(conn, subject, event).await
        }

        async fn record(
            &self,
            conn: &mut PgConnection,
            subject: &str,
            event: Event,
        ) -> Result<(), ErasureError> {
            let Some(trace) = self.0.as_deref() else {
                return Ok(());
            };
            trace
                .record_next(conn, &record(subject, event))
                .await
                .map_err(erasure_error)
        }

        /// Inserts the line on its own connection, for a step that committed
        /// nothing or committed on its own.
        pub(crate) async fn emit_on(
            &self,
            pool: &PgPool,
            subject: &str,
            event: Event,
        ) -> Result<(), ErasureError> {
            protocol(event);
            if self.0.is_none() {
                return Ok(());
            }
            self.prepare(pool).await?;
            let mut conn = pool.acquire().await?;
            self.record(&mut conn, subject, event).await
        }
    }

    fn saga(record: TraceRecord, state: Saga) -> TraceRecord {
        record.state("op", state.op).state("job", state.job)
    }

    fn record(subject: &str, event: Event) -> TraceRecord {
        let line = TraceRecord::new(MODEL, event.node(), event.name()).arg("subject", subject);
        match event {
            Event::EraseCommit => saga(line, Saga::PENDING),
            Event::Inline { answer, state } => {
                let line = line.arg("answer", answer.model_name());
                match state {
                    Some(state) => saga(line, state),
                    None => line,
                }
            }
            Event::Claim { attempts } => line.state("attempts", i64::from(attempts)),
            Event::WorkerDelete { answer, state } => {
                saga(line.arg("answer", answer.model_name()), state)
            }
            Event::EraseLock
            | Event::EraseProduct
            | Event::RequestGuarded
            | Event::RequestRejected => line,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{Event, Saga, record};
        use crate::kernel::DeletionAnswer;
        use baukit_trace::{TraceMap, TraceValue};

        fn value<'a>(map: &'a TraceMap, key: &str) -> Option<&'a TraceValue> {
            map.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value)
        }

        #[test]
        fn lines_carry_the_subject_and_the_schema_keys() {
            let line = record(
                "alice",
                Event::Inline {
                    answer: DeletionAnswer::Rejected,
                    state: Some(Saga::PENDING),
                },
            );
            assert_eq!(line.event, "Inline");
            assert_eq!(value(&line.args, "subject"), Some(&"alice".into()));
            assert_eq!(value(&line.args, "answer"), Some(&"404other".into()));
            assert_eq!(value(&line.state, "op"), Some(&"pending".into()));
            let claimed = record(
                "alice",
                Event::Inline {
                    answer: DeletionAnswer::Deleted,
                    state: None,
                },
            );
            assert!(value(&claimed.state, "op").is_none());
            let commit = record("alice", Event::EraseCommit);
            assert_eq!(value(&commit.state, "job"), Some(&"pending".into()));
        }

        #[tokio::test]
        async fn observing_returns_the_answer_the_deleter_recorded() {
            let (outcome, answer) = super::observing(async {
                super::super::observe_deletion_status_with(404, false, |_, _| Ok(()))
            })
            .await;
            assert_eq!(outcome, Ok(()));
            assert_eq!(answer, Some(DeletionAnswer::Rejected));
            let (_, none) = super::observing(async {}).await;
            assert_eq!(none, None);
        }
    }
}

#[cfg(feature = "trace-validation")]
impl crate::PostgresErasureStore {
    /// Logs `RequestGuarded` for `subject` on `conn`, as [`Self::guard_subject`]
    /// does. For trace tests that replay an older request path against the
    /// trace spec; production code goes through [`Self::guard_subject`].
    ///
    /// # Errors
    /// [`crate::ErasureError::Database`] when the insert fails.
    #[doc(hidden)]
    pub async fn trace_request_guarded(
        &self,
        conn: &mut sqlx::PgConnection,
        subject: &str,
    ) -> Result<(), crate::ErasureError> {
        let tracer = self.trace().tracer();
        tracer.prepare(self.pool()).await?;
        tracer.emit(conn, subject, Event::request_guarded()).await
    }
}

#[cfg(all(test, not(feature = "trace-validation")))]
mod disabled_tests {
    use super::ErasureTrace;

    #[test]
    fn without_the_feature_the_trace_holds_nothing() {
        assert_eq!(size_of::<ErasureTrace>(), 0);
    }
}
