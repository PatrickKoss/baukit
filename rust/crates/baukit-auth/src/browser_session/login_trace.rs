//! `Login` lines for the ErasureSaga trace (`models/ErasureSaga`).
//!
//! A sign-in is the model's `Login`: it starts a new authenticated session for
//! the subject. The line goes to `baukit_trace_events` with a `seq` from
//! `baukit_trace_seq`, so it sorts among the erasure lines of other processes,
//! and it carries the subject in `args.subject`. It leaves out the model's
//! `authAt`, which the trace spec then does not check.

#[cfg(not(feature = "trace-validation"))]
mod imp {
    use std::future::{Future, ready};

    use sqlx::PgPool;

    use crate::browser_session::trace::SessionTraceError;

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Logins;

    impl Logins {
        pub(crate) const fn none() -> Self {
            Self
        }

        pub(crate) fn from_env(_process: &str, _pool: PgPool) -> Result<Self, SessionTraceError> {
            Ok(Self)
        }

        pub(crate) fn signed_in(
            &self,
            _subject: &str,
        ) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
            ready(Ok(()))
        }
    }
}

#[cfg(feature = "trace-validation")]
mod imp {
    use std::sync::Arc;

    use baukit_core::error_text::into_sqlx_error;
    use baukit_trace::{
        SelectedTraceSink, TraceError, TraceRecord, TraceRun, database::DatabaseTrace,
    };
    use sqlx::PgPool;

    use crate::browser_session::trace::SessionTraceError;

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Logins(Option<Arc<(DatabaseTrace, PgPool)>>);

    pub(super) fn store_error(error: TraceError) -> sqlx::Error {
        match error {
            TraceError::Database(error) => error,
            other => into_sqlx_error(other),
        }
    }

    impl Logins {
        pub(crate) const fn none() -> Self {
            Self(None)
        }

        pub(crate) fn from_env(process: &str, pool: PgPool) -> Result<Self, SessionTraceError> {
            let run = TraceRun::new(process, 0).map_err(|_| SessionTraceError::new(process))?;
            Ok(Self::from_sink(SelectedTraceSink::from_env(run), pool))
        }

        pub(crate) fn from_sink(sink: SelectedTraceSink, pool: PgPool) -> Self {
            Self(Some(Arc::new((DatabaseTrace::new(sink), pool))))
        }

        pub(crate) async fn signed_in(&self, subject: &str) -> Result<(), sqlx::Error> {
            let Some((trace, pool)) = self.0.as_deref() else {
                return Ok(());
            };
            trace.prepare(pool).await.map_err(store_error)?;
            let mut conn = pool.acquire().await?;
            let line = TraceRecord::new("ErasureSaga", "user", "Login").arg("subject", subject);
            trace
                .record_next(&mut conn, &line)
                .await
                .map_err(store_error)
        }
    }
}

pub(crate) use imp::Logins;

#[cfg(all(test, not(feature = "trace-validation")))]
mod tests {
    #[test]
    fn without_the_feature_the_login_trace_holds_nothing() {
        assert_eq!(size_of::<super::Logins>(), 0);
        assert_eq!(size_of::<crate::browser_session::SessionTrace>(), 0);
    }
}

#[cfg(all(test, feature = "trace-validation"))]
mod store_error_tests {
    use baukit_core::error_text::database_error_without_values;
    use baukit_trace::TraceError;

    #[test]
    fn a_trace_that_fails_outside_the_database_keeps_its_cause() {
        let cause = TraceError::Poisoned.to_string();
        let error = super::imp::store_error(TraceError::Poisoned);
        assert_eq!(database_error_without_values(&error), cause);
    }
}
