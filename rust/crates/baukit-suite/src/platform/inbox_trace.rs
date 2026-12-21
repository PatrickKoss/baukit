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
//! which the model allows. A trace write that fails is logged and drops the
//! rest of that request's lines; it never fails the request.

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

    use baukit_core::savepoint::Savepoint;
    use baukit_trace::{SelectedTraceSink, TraceRecord, TraceRun, database::DatabaseTrace};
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
                return Request::untraced();
            };
            if let Err(error) = trace.prepare(pool).await {
                tracing::warn!(%error, message = "suite inbox trace table unavailable");
                return Request::untraced();
            }
            let worker = event
                .trace_delivery()
                .map_or_else(|| uuid::Uuid::new_v4().simple().to_string(), str::to_owned);
            Request {
                trace: Some(Arc::clone(trace)),
                pool: Some(pool.clone()),
                worker,
                in_flight: true,
            }
        }

        /// Takes the inbox lock exclusively for a purge. `false` when the lock
        /// failed and the purge must not log lines.
        pub(crate) async fn lock_exclusive(&self, conn: &mut PgConnection) -> bool {
            if self.0.is_none() {
                return true;
            }
            match sqlx::query(EXCLUSIVE_LOCK_SQL).execute(conn).await {
                Ok(_) => true,
                Err(error) => {
                    tracing::warn!(%error, message = "suite inbox trace lock failed");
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
                tracing::warn!(%error, message = "suite inbox purge line lost");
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
    }

    impl Request {
        fn untraced() -> Self {
            Self {
                trace: None,
                pool: None,
                worker: String::new(),
                in_flight: false,
            }
        }

        pub(crate) const fn active(&self) -> bool {
            self.trace.is_some()
        }

        /// Stops logging this request after a lost line, so the trace keeps
        /// what was written and the worker stays in flight.
        fn lose(&mut self, error: impl std::fmt::Display) {
            tracing::warn!(%error, worker = %self.worker, message = "suite inbox trace line lost");
            self.trace = None;
            self.in_flight = false;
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
                return sqlx::query_scalar(sql)
                    .bind(event_id)
                    .fetch_optional(pool)
                    .await;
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
                self.lose(error);
                return Ok(previous);
            }
            self.in_flight = false;
            if let Err(error) = tx.commit().await {
                self.lose(error);
                return Ok(previous);
            }
            self.in_flight = outcome == "prepared";
            Ok(previous)
        }

        /// Takes the inbox lock exclusively at the start of the receipt
        /// transaction.
        pub(crate) async fn lock(&mut self, conn: &mut PgConnection) {
            if self.trace.is_none() {
                return;
            }
            if let Err(error) = sqlx::query(EXCLUSIVE_LOCK_SQL).execute(conn).await {
                self.lose(error);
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
                self.lose(error);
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
                tracing::warn!(worker = %self.worker, message = "suite inbox cancel line lost");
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
                        tracing::warn!(%error, message = "suite inbox cancel line lost");
                    }
                }
                .in_current_span(),
            );
        }
    }

    /// Inserts `record` in a savepoint, so a failed insert leaves the
    /// enclosing transaction usable.
    async fn record_in_savepoint(
        trace: &DatabaseTrace,
        conn: &mut PgConnection,
        record: &TraceRecord,
    ) -> Result<(), baukit_trace::TraceError> {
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

        #[tokio::test]
        #[ignore = "requires Docker PostgreSQL"]
        async fn a_lost_line_leaves_the_transaction_to_its_owner()
        -> Result<(), Box<dyn std::error::Error>> {
            let database = PostgresTestOptions::new().start().await?;
            let pool = PgPool::connect(database.connection_url()).await?;
            sqlx::raw_sql("CREATE TABLE receipts (event_id text)")
                .execute(&pool)
                .await?;
            let dir = std::env::temp_dir();
            let sink =
                SelectedTraceSink::from_dir(Some(dir.as_os_str()), TraceRun::new("inbox", 0)?);
            let tracer = Tracer::from_sink(sink);
            assert!(tracer.active());

            for purge in [true, false] {
                let mut transaction = pool.begin().await?;
                let failed = sqlx::query("SELECT 1 / 0").execute(&mut *transaction).await;
                assert!(failed.is_err());
                if purge {
                    tracer.purged(&mut transaction, "e1").await;
                    tracer.purged(&mut transaction, "e2").await;
                } else {
                    let mut request = Request {
                        trace: tracer.0.clone(),
                        pool: None,
                        worker: "w1".to_owned(),
                        in_flight: true,
                    };
                    request.committing(&mut transaction, "applied").await;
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
