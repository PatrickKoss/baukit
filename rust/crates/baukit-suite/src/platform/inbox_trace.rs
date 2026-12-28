//! SuiteInbox trace events (`models/SuiteInbox`).
//!
//! [`SuiteInboxTrace`] is what [`super::PostgresPlatformInbox`] emits through:
//! `PreRead` and `Commit` from `receive`, `Cancel` when a request that passed
//! its pre-read ends without a receipt transaction, and one `Purge` per
//! receipt `purge_received_before` deleted. The hub's `Send` comes from
//! `hub_stand_in::InboxSendTrace`. Without the `trace-validation` feature every
//! method is a no-op and the trace holds nothing.
//!
//! Every line goes to `baukit_trace_events` with a `seq` from
//! `baukit_trace_seq`, in the transaction of the change it describes, so the
//! api, the worker's purge and the hub merge in the order PostgreSQL
//! committed them. A traced pre-read takes a shared advisory lock, and the
//! receipt and purge transactions take it exclusively, so a pre-read line
//! never sorts on the wrong side of a receipt it did or did not see.
//!
//! The model's worker `w` is the delivery attempt: the receiver copies
//! `x-suite-delivery-id` into the event, and a request without one gets a
//! fresh id. A request killed with its process leaves its worker in flight,
//! which the model allows. A trace write that fails drops the rest of that
//! request's lines and never fails the request. When the step it describes took
//! place, `baukit_trace::report_lost_events` says so. A step whose transaction
//! is broken did not take place, so its missing line is only logged. So is a
//! missing `Cancel`, which leaves its worker in flight too.

/// The SuiteInbox trace output of one inbox. [`super::PostgresPlatformInbox::new`]
/// reads it from the environment; [`super::PostgresPlatformInbox::with_trace`]
/// replaces it.
///
/// Without the `trace-validation` feature it is empty and changes nothing.
#[derive(Clone, Debug, Default)]
pub struct SuiteInboxTrace(pub(crate) imp::Tracer);

impl SuiteInboxTrace {
    /// A trace that writes nothing.
    #[must_use]
    pub fn disabled() -> Self {
        Self::default()
    }

    /// With the `trace-validation` feature and `BAUKIT_TRACE_DIR` set, inserts
    /// every SuiteInbox line into `baukit_trace_events` under `process`. Name
    /// each process uniquely, because processes share the table. Otherwise
    /// the trace writes nothing.
    ///
    /// # Errors
    /// [`super::PlatformError::Invalid`] when the feature is on and `process`
    /// is not ASCII letters, digits, `_` and `-`.
    pub fn from_env(process: &str) -> Result<Self, super::PlatformError> {
        imp::Tracer::from_env(process).map(Self)
    }

    /// [`Self::from_env`] under a process name of its own.
    pub(crate) fn for_inbox() -> Self {
        Self(imp::Tracer::for_inbox())
    }

    /// Writes through `sink`, whose run names the process.
    #[cfg(feature = "trace-validation")]
    #[must_use]
    pub fn from_sink(sink: baukit_trace::SelectedTraceSink) -> Self {
        Self(imp::Tracer::from_sink(sink))
    }
}

/// The receipt the pre-read found, compared with the delivered body.
pub(crate) fn pre_read_outcome(previous: Option<&[u8]>, body_hash: &[u8]) -> &'static str {
    match previous {
        None => "prepared",
        Some(previous) if previous == body_hash => "duplicate",
        Some(_) => "conflict",
    }
}

#[cfg(not(feature = "trace-validation"))]
pub(crate) mod imp {
    use std::future::{Future, ready};

    use sqlx::{PgConnection, PgPool};

    use super::super::{PlatformError, PlatformEvent};

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Tracer;

    /// Without the feature a request carries nothing.
    #[derive(Debug)]
    pub(crate) struct Request;

    impl Tracer {
        pub(crate) const fn from_env(_process: &str) -> Result<Self, PlatformError> {
            Ok(Self)
        }

        pub(crate) const fn for_inbox() -> Self {
            Self
        }

        pub(crate) fn request(
            &self,
            _pool: &PgPool,
            _event: &PlatformEvent,
        ) -> impl Future<Output = Request> + Send {
            ready(Request)
        }
    }

    impl Request {
        pub(crate) const fn active(&self) -> bool {
            false
        }

        pub(crate) async fn pre_read(
            &self,
            pool: &PgPool,
            sql: &'static str,
            event_id: &str,
            _body_hash: &[u8],
        ) -> Result<Option<Vec<u8>>, sqlx::Error> {
            sqlx::query_scalar(sql)
                .bind(event_id)
                .fetch_optional(pool)
                .await
        }

        pub(crate) fn lock(&self, _conn: &mut PgConnection) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(crate) fn committing(
            &self,
            _conn: &mut PgConnection,
            _outcome: &'static str,
        ) -> impl Future<Output = ()> + Send {
            ready(())
        }
    }
}

#[cfg(feature = "trace-validation")]
pub(crate) mod imp {
    use std::sync::Arc;

    use baukit_core::{
        error_text::error_without_values,
        savepoint::{Savepoint, require_open_transaction},
    };
    use baukit_trace::{
        SelectedTraceSink, TraceError, TraceRecord, TraceRun, database::DatabaseTrace,
        report_lost_events,
    };
    use sqlx::{PgConnection, PgPool};
    use tracing::Instrument as _;

    use super::super::{PlatformError, PlatformEvent};
    use super::pre_read_outcome;

    const MODEL: &str = "SuiteInbox";
    const SHARED_LOCK_SQL: &str =
        "SELECT pg_advisory_xact_lock_shared(hashtextextended('baukit-suite:inbox-trace', 0))";
    const EXCLUSIVE_LOCK_SQL: &str =
        "SELECT pg_advisory_xact_lock(hashtextextended('baukit-suite:inbox-trace', 0))";

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Tracer(Option<Arc<DatabaseTrace>>);

    impl Tracer {
        pub(crate) fn from_env(process: &str) -> Result<Self, PlatformError> {
            let run = TraceRun::new(process, 0).map_err(|_| PlatformError::Invalid)?;
            Ok(Self::from_sink(SelectedTraceSink::from_env(run)))
        }

        pub(crate) fn for_inbox() -> Self {
            let process = format!("suite-inbox-{}", uuid::Uuid::new_v4().simple());
            Self::from_env(&process).unwrap_or_default()
        }

        pub(crate) fn from_sink(sink: SelectedTraceSink) -> Self {
            if sink.process().is_none() {
                return Self(None);
            }
            Self(Some(Arc::new(DatabaseTrace::new(sink))))
        }

        pub(crate) const fn active(&self) -> bool {
            self.0.is_some()
        }

        /// A request whose lines go to this trace, or an untraced one when the
        /// trace is off or its table cannot be created.
        pub(crate) async fn request(&self, pool: &PgPool, event: &PlatformEvent) -> Request {
            let Some(trace) = self.0.as_ref() else {
                return Request::untraced(None);
            };
            if let Err(error) = trace.prepare(pool).await {
                return Request::untraced(Some(error));
            }
            let worker = event
                .trace_delivery()
                .map_or_else(|| uuid::Uuid::new_v4().simple().to_string(), str::to_owned);
            Request {
                trace: Some(Arc::clone(trace)),
                pool: Some(pool.clone()),
                worker,
                in_flight: true,
                unprepared: None,
            }
        }

        /// Takes the inbox lock exclusively for a purge. `false` when the lock
        /// failed, which ends the purge transaction, so nothing is purged.
        pub(crate) async fn lock_exclusive(&self, conn: &mut PgConnection) -> bool {
            if self.0.is_none() {
                return true;
            }
            match sqlx::query(EXCLUSIVE_LOCK_SQL).execute(conn).await {
                Ok(_) => true,
                Err(error) => {
                    tracing::warn!(error = %error_without_values(&error), message = "suite inbox trace lock failed");
                    false
                }
            }
        }

        /// Logs one purged receipt in the purge transaction.
        pub(crate) async fn purged(&self, conn: &mut PgConnection, event_id: &str) {
            let Some(trace) = self.0.as_deref() else {
                return;
            };
            let record = TraceRecord::new(MODEL, "inbox", "Purge").arg("e", event_id);
            if let Err(error) = record_in_savepoint(trace, conn, &record).await {
                report_lost_step(conn, "Purge", &error).await;
            }
        }
    }

    /// One delivery attempt. While it is in flight, dropping it logs `Cancel`.
    #[derive(Debug)]
    pub(crate) struct Request {
        trace: Option<Arc<DatabaseTrace>>,
        pool: Option<PgPool>,
        worker: String,
        in_flight: bool,
        /// Why the trace table could not be created.
        unprepared: Option<TraceError>,
    }

    impl Request {
        const fn untraced(unprepared: Option<TraceError>) -> Self {
            Self {
                trace: None,
                pool: None,
                worker: String::new(),
                in_flight: false,
                unprepared,
            }
        }

        pub(crate) const fn active(&self) -> bool {
            self.trace.is_some()
        }

        /// Stops logging this request after a lost line, so the trace keeps
        /// what was written and the worker stays in flight.
        fn stop(&mut self) {
            self.trace = None;
            self.in_flight = false;
        }

        /// The receipt read succeeded without its line.
        fn lost_pre_read(&mut self, error: impl std::fmt::Display) {
            report_lost_events(format_args!("SuiteInbox PreRead: {error}"));
            self.stop();
        }

        fn record(&self, event: &str) -> TraceRecord {
            TraceRecord::new(MODEL, self.worker.as_str(), event).arg("w", self.worker.as_str())
        }

        /// Runs the receipt read `sql`. A traced request runs it under the
        /// shared inbox lock and logs `PreRead` in the same transaction.
        pub(crate) async fn pre_read(
            &mut self,
            pool: &PgPool,
            sql: &'static str,
            event_id: &str,
            body_hash: &[u8],
        ) -> Result<Option<Vec<u8>>, sqlx::Error> {
            let Some(trace) = self.trace.clone() else {
                let previous = sqlx::query_scalar(sql)
                    .bind(event_id)
                    .fetch_optional(pool)
                    .await?;
                if let Some(error) = self.unprepared.take() {
                    self.lost_pre_read(error);
                }
                return Ok(previous);
            };
            let mut tx = pool.begin().await?;
            sqlx::query(SHARED_LOCK_SQL).execute(&mut *tx).await?;
            let previous: Option<Vec<u8>> = sqlx::query_scalar(sql)
                .bind(event_id)
                .fetch_optional(&mut *tx)
                .await?;
            let outcome = pre_read_outcome(previous.as_deref(), body_hash);
            let record = self.record("PreRead").state("outcome", outcome);
            if let Err(error) = trace.record_next(&mut tx, &record).await {
                self.lost_pre_read(error);
                return Ok(previous);
            }
            self.in_flight = false;
            if let Err(error) = tx.commit().await {
                self.lost_pre_read(error);
                return Ok(previous);
            }
            self.in_flight = outcome == "prepared";
            Ok(previous)
        }

        /// Takes the inbox lock exclusively at the start of the receipt
        /// transaction. A failure ends that transaction, so no receipt lacks its
        /// line, and the worker stays in flight.
        pub(crate) async fn lock(&mut self, conn: &mut PgConnection) {
            if self.trace.is_none() {
                return;
            }
            if let Err(error) = sqlx::query(EXCLUSIVE_LOCK_SQL).execute(conn).await {
                tracing::warn!(error = %error_without_values(&error), worker = %self.worker, message = "suite inbox trace lock failed");
                self.stop();
            }
        }

        /// Logs `Commit` in the receipt transaction, just before it commits.
        /// From here on a dropped request is not a cancellation: the commit
        /// may land.
        pub(crate) async fn committing(&mut self, conn: &mut PgConnection, outcome: &'static str) {
            let Some(trace) = self.trace.clone() else {
                return;
            };
            self.in_flight = false;
            let record = self.record("Commit").state("outcome", outcome);
            if let Err(error) = record_in_savepoint(&trace, conn, &record).await {
                report_lost_step(conn, "Commit", &error).await;
                self.stop();
            }
        }
    }

    impl Drop for Request {
        fn drop(&mut self) {
            if !self.in_flight {
                return;
            }
            let (Some(trace), Some(pool)) = (self.trace.take(), self.pool.take()) else {
                return;
            };
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                tracing::warn!(worker = %self.worker, message = "suite inbox request ended with its process");
                return;
            };
            let record = self.record("Cancel");
            runtime.spawn(
                async move {
                    let result = match pool.acquire().await {
                        Ok(mut conn) => trace.record_next(&mut conn, &record).await,
                        Err(error) => Err(error.into()),
                    };
                    if let Err(error) = result {
                        tracing::warn!(error = %error_without_values(&error), message = "suite inbox cancel was not logged");
                    }
                }
                .in_current_span(),
            );
        }
    }

    /// `event` has no line. It is lost when the transaction can still commit the step.
    async fn report_lost_step(conn: &mut PgConnection, event: &str, error: &TraceError) {
        match require_open_transaction(conn).await {
            Ok(()) => report_lost_events(format_args!(
                "SuiteInbox {event}: {}",
                error_without_values(error)
            )),
            Err(_) => {
                tracing::warn!(error = %error_without_values(error), event, message = "suite inbox step failed with its line");
            }
        }
    }

    /// Inserts `record` in a savepoint, so a failed insert leaves the
    /// enclosing transaction usable.
    async fn record_in_savepoint(
        trace: &DatabaseTrace,
        conn: &mut PgConnection,
        record: &TraceRecord,
    ) -> Result<(), TraceError> {
        let mut savepoint = Savepoint::open(conn).await?;
        let recorded = trace.record_next(savepoint.connection(), record).await;
        savepoint.close(recorded, Into::into).await
    }

    #[cfg(test)]
    mod tests {
        use baukit_test::PostgresTestOptions;
        use baukit_trace::{SelectedTraceSink, TraceRun};
        use sqlx::PgPool;

        use super::{Request, Tracer};
        use crate::lost_events_output::{in_child, reported_by};

        /// The transaction stays usable without `baukit_trace_events`, so both steps can commit.
        #[tokio::test]
        #[ignore = "requires Docker PostgreSQL"]
        async fn a_step_that_can_commit_without_its_line_is_reported()
        -> Result<(), Box<dyn std::error::Error>> {
            if !in_child() {
                let reported = reported_by(
                    module_path!(),
                    "a_step_that_can_commit_without_its_line_is_reported",
                )?;
                let events: Vec<_> = reported
                    .iter()
                    .filter_map(|reason| reason.split(':').next())
                    .collect();
                assert_eq!(
                    events,
                    [
                        "SuiteInbox Purge",
                        "SuiteInbox Commit",
                        "SuiteInbox PreRead"
                    ],
                    "{reported:?}"
                );
                return Ok(());
            }
            let database = PostgresTestOptions::new().start().await?;
            let pool = PgPool::connect(database.connection_url()).await?;
            let tracer = tracer()?;
            for broken in [true, false] {
                let mut transaction = pool.begin().await?;
                if broken {
                    let failed = sqlx::query("SELECT 1 / 0").execute(&mut *transaction).await;
                    assert!(failed.is_err());
                }
                tracer.purged(&mut transaction, "e1").await;
                request(&tracer)
                    .committing(&mut transaction, "applied")
                    .await;
            }
            let mut unprepared = Request::untraced(Some(sqlx::Error::PoolTimedOut.into()));
            for sql in ["SELECT nothing", "SELECT NULL::bytea WHERE $1 = ''"] {
                let read = unprepared.pre_read(&pool, sql, "e1", b"").await;
                assert_eq!(read.is_ok(), sql.contains("bytea"));
            }
            Ok(())
        }

        /// The model lets a cancelled worker stay in flight, so a closed pool loses nothing.
        #[tokio::test]
        async fn a_cancel_without_its_line_is_no_loss() -> Result<(), Box<dyn std::error::Error>> {
            if !in_child() {
                let reported = reported_by(module_path!(), "a_cancel_without_its_line_is_no_loss")?;
                assert_eq!(reported, Vec::<String>::new());
                return Ok(());
            }
            let pool = PgPool::connect_lazy("postgres://localhost/unused")?;
            pool.close().await;
            let mut cancelled = request(&tracer()?);
            cancelled.pool = Some(pool);
            drop(cancelled);
            tokio::task::yield_now().await;
            Ok(())
        }

        fn tracer() -> Result<Tracer, baukit_trace::TraceError> {
            let dir = std::env::temp_dir();
            let run = TraceRun::new("inbox", 0)?;
            Ok(Tracer::from_sink(SelectedTraceSink::from_dir(
                Some(dir.as_os_str()),
                run,
            )))
        }

        fn request(tracer: &Tracer) -> Request {
            Request {
                trace: tracer.0.clone(),
                pool: None,
                worker: "w1".to_owned(),
                in_flight: true,
                unprepared: None,
            }
        }

        #[tokio::test]
        #[ignore = "requires Docker PostgreSQL"]
        async fn a_lost_line_leaves_the_transaction_to_its_owner()
        -> Result<(), Box<dyn std::error::Error>> {
            let database = PostgresTestOptions::new().start().await?;
            let pool = PgPool::connect(database.connection_url()).await?;
            sqlx::raw_sql("CREATE TABLE receipts (event_id text)")
                .execute(&pool)
                .await?;
            let tracer = tracer()?;
            assert!(tracer.active());

            for purge in [true, false] {
                let mut transaction = pool.begin().await?;
                let failed = sqlx::query("SELECT 1 / 0").execute(&mut *transaction).await;
                assert!(failed.is_err());
                if purge {
                    tracer.purged(&mut transaction, "e1").await;
                    tracer.purged(&mut transaction, "e2").await;
                } else {
                    request(&tracer)
                        .committing(&mut transaction, "applied")
                        .await;
                }
                let later = sqlx::query("INSERT INTO receipts VALUES ('late')")
                    .execute(&mut *transaction)
                    .await;
                assert!(later.is_err(), "purge={purge}");
                transaction.rollback().await?;
            }
            let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM receipts")
                .fetch_one(&pool)
                .await?;
            assert_eq!(stored, 0);
            Ok(())
        }
    }
}
