use std::{pin::pin, time::Duration};

use baukit_resilience::{Backoff, SplitMixRng};
use baukit_runtime::{
    Panicked, ShutdownToken,
    answer_limit::{ANSWER_LIMIT, answered},
    catch_panic,
};
use sqlx::{
    PgPool,
    postgres::{PgListener, PgPoolOptions},
};
use tokio::{task::JoinHandle, time::timeout};
use tracing::Instrument as _;

use crate::{JobWakeup, database_error_without_values};

/// Channel the store notifies on every inserted or requeued job.
pub const JOB_ENQUEUED_CHANNEL: &str = "job_enqueued";

const RECONNECT_INITIAL: Duration = Duration::from_millis(250);
const RECONNECT_MAX: Duration = Duration::from_secs(30);
/// How long the listener hears nothing before it asks whether its connection still works.
const QUIET_LIMIT: Duration = Duration::from_mins(1);

/// Spawns a task that turns `NOTIFY job_enqueued` into [`JobWakeup::wake`].
///
/// The task opens one connection of its own with the connect options of `pool`
/// and takes no place in `pool`. It listens until `pool` closes. Behind a
/// transaction-mode pooler such as PgBouncer, `LISTEN` misses every
/// notification, so pass a pool that connects to PostgreSQL directly, for
/// example one built from `baukit_config::DatabaseConfig::listener_config`
/// with `listen_url` set.
///
/// The runner wakes each time the task starts to listen, because the database keeps no notification
/// for a listener that comes later. A lost connection, or a panic while it listens, wakes the runner
/// too, and the task reconnects with jittered backoff capped at 30 s.
/// After a minute without a notification the task asks the database for an answer, and it counts a
/// connection that stays silent for another 35 s as lost. The runner hears nothing from the loss
/// until the listener is back, and finds jobs of that time when it polls.
///
/// sqlx gives no way to close a listener, it sends `UNLISTEN` and waits for the answer. On a lost
/// connection that wait, with its socket, ends when TCP gives up on the unanswered bytes, on Linux
/// after about 15 minutes. A loss takes at least 95 s to notice, so about ten can wait at a time.
///
/// Each reconnect uses the pool's current connect options. Run
/// `baukit_ops::refresh_credentials` for a pool built only for the
/// listener, so that it follows rotated credentials too. The task ends when
/// `shutdown` begins.
pub fn spawn_enqueue_listener(
    pool: PgPool,
    wakeup: JobWakeup,
    shutdown: ShutdownToken,
) -> JoinHandle<()> {
    tokio::spawn(
        async move {
            tokio::select! {
                () = shutdown.cancelled() => {}
                () = listen_forever(Notifications::new(pool, wakeup.clone()), &wakeup) => {}
            }
        }
        .in_current_span(),
    )
}

trait Listen {
    /// Returns when the connection drops or fails. Every notification resets
    /// `failures`, so a healthy listener reconnects fast after a drop.
    fn until_lost(
        &mut self,
        failures: &mut u32,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send;
}

async fn listen_forever(mut listener: impl Listen, wakeup: &JobWakeup) {
    let backoff = Backoff::new(RECONNECT_INITIAL, RECONNECT_MAX);
    let mut jitter = SplitMixRng::from_entropy();
    let mut failures = 0_u32;
    loop {
        match catch_panic(pin!(listener.until_lost(&mut failures))).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(
                    error = database_error_without_values(&error),
                    "job enqueue listener failed; polling continues"
                );
            }
            Err(Panicked) => {
                tracing::error!("job enqueue listener panicked; polling continues");
            }
        }
        wakeup.wake();
        let delay = backoff.next_delay(failures, &mut jitter);
        failures = failures.saturating_add(1);
        tokio::time::sleep(delay).await;
    }
}

struct Notifications {
    pool: PgPool,
    wakeup: JobWakeup,
    quiet_limit: Duration,
    answer_limit: Duration,
}

impl Notifications {
    const fn new(pool: PgPool, wakeup: JobWakeup) -> Self {
        Self {
            pool,
            wakeup,
            quiet_limit: QUIET_LIMIT,
            answer_limit: ANSWER_LIMIT,
        }
    }

    /// A dropped `PgListener` sends `UNLISTEN *` and waits for the answer without a limit, so it
    /// never gets a connection of the caller's pool.
    async fn connect(&self) -> Result<PgListener, sqlx::Error> {
        let own = PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy_with(self.pool.connect_options().as_ref().clone());
        let mut listener = PgListener::connect_with(&own).await?;
        listener.eager_reconnect(false);
        listener.listen(JOB_ENQUEUED_CHANNEL).await?;
        Ok(listener)
    }

    async fn listen(&self, failures: &mut u32) -> Result<(), sqlx::Error> {
        let mut listener = answered(self.answer_limit, self.connect()).await?;
        self.wakeup.wake();
        loop {
            match timeout(self.quiet_limit, listener.try_recv()).await {
                Ok(Ok(Some(_))) => self.wakeup.wake(),
                Ok(lost) => return lost.map(drop),
                Err(_) => {
                    let alive = sqlx::query("SELECT 1").execute(&mut listener);
                    answered(self.answer_limit, alive).await?;
                }
            }
            *failures = 0;
        }
    }
}

impl Listen for Notifications {
    async fn until_lost(&mut self, failures: &mut u32) -> Result<(), sqlx::Error> {
        tokio::select! {
            () = self.pool.close_event() => Err(sqlx::Error::PoolClosed),
            lost = self.listen(failures) => lost,
        }
    }
}

/// Sends the wake-up inside the caller's transaction, so listeners hear it
/// only after the row commits.
pub(super) async fn notify_enqueued(
    connection: &mut sqlx::PgConnection,
    job_type: &str,
) -> Result<(), crate::StoreError> {
    sqlx::query("SELECT pg_notify($1, $2)")
        .bind(JOB_ENQUEUED_CHANNEL)
        .bind(job_type)
        .execute(connection)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct PanicsOnce<'a> {
        calls: &'a mut u32,
    }

    impl Listen for PanicsOnce<'_> {
        async fn until_lost(&mut self, _failures: &mut u32) -> Result<(), sqlx::Error> {
            *self.calls += 1;
            assert_ne!(*self.calls, 1, "a bug in the listener");
            std::future::pending().await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_listener_wakes_the_runner_and_listens_again_after_a_panic() {
        let wakeup = JobWakeup::new();
        let mut calls = 0_u32;
        let listener = PanicsOnce { calls: &mut calls };

        tokio::time::timeout(RECONNECT_MAX, listen_forever(listener, &wakeup))
            .await
            .expect_err("the second call still listens");

        assert_eq!(calls, 2);
        tokio::time::timeout(RECONNECT_MAX, wakeup.woken())
            .await
            .expect("the panic wakes the runner once");
    }

    struct FailsOnce {
        failure: Option<sqlx::Error>,
    }

    impl Listen for FailsOnce {
        async fn until_lost(&mut self, _failures: &mut u32) -> Result<(), sqlx::Error> {
            match self.failure.take() {
                Some(failure) => Err(failure),
                None => std::future::pending().await,
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_listener_logs_its_cause_once_and_no_value_of_a_row() {
        let value = "a private note";
        let capture = baukit_test::TraceCapture::install();
        let listener = FailsOnce {
            failure: Some(baukit_test::rejected_value_error(value)),
        };

        tokio::time::timeout(RECONNECT_MAX, listen_forever(listener, &JobWakeup::new()))
            .await
            .expect_err("the second call still listens");

        baukit_test::assert_failure_logged_once(&capture, value);
    }

    /// The session of the listener after `previous`.
    async fn session(admin: &PgPool, previous: i32) -> i32 {
        loop {
            let session: Option<i32> = sqlx::query_scalar(
                "SELECT pid FROM pg_stat_activity \
                 WHERE application_name = 'listener' AND datname = current_database() AND pid <> $1",
            )
            .bind(previous)
            .fetch_optional(admin)
            .await
            .expect("sessions");
            if let Some(session) = session {
                return session;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    #[ignore = "requires Docker PostgreSQL"]
    async fn the_listener_hears_again_after_a_cut_and_takes_no_place_of_the_pool() {
        const LIMIT: Duration = Duration::from_secs(1);
        const HANGS: Duration = Duration::from_secs(20);
        let server = baukit_test::start_postgres()
            .await
            .expect("start PostgreSQL");
        let admin = PgPool::connect(server.connection_url())
            .await
            .expect("connect");
        let link = baukit_test::CuttableLink::open(server.connection_url())
            .await
            .expect("open the link");
        let options = link
            .url()
            .parse::<sqlx::postgres::PgConnectOptions>()
            .expect("URL")
            .application_name("listener");
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy_with(options);
        let wakeup = JobWakeup::new();
        let mut listener = Notifications::new(pool.clone(), wakeup.clone());
        listener.quiet_limit = LIMIT;
        listener.answer_limit = LIMIT;
        let woken = wakeup.clone();
        let task = tokio::spawn(async move { listen_forever(listener, &wakeup).await });
        let first = timeout(HANGS, session(&admin, 0)).await.expect("listens");
        timeout(HANGS, woken.woken())
            .await
            .expect("the runner looks for jobs from before the first LISTEN");
        tokio::time::sleep(LIMIT * 4).await;
        assert_eq!(pool.size(), 0);

        link.cut();
        let second = timeout(HANGS, session(&admin, first))
            .await
            .expect("the listener reconnects");
        while timeout(LIMIT * 2, woken.woken()).await.is_ok() {}
        sqlx::query("SELECT pg_notify($1, '')")
            .bind(JOB_ENQUEUED_CHANNEL)
            .execute(&admin)
            .await
            .expect("notify");

        timeout(HANGS, woken.woken())
            .await
            .expect("the listener hears it");
        tokio::time::sleep(RECONNECT_INITIAL * 4).await;
        let sessions: Vec<i32> = sqlx::query_scalar(
            "SELECT pid FROM pg_stat_activity \
             WHERE application_name = 'listener' AND datname = current_database() AND pid <> $1",
        )
        .bind(first)
        .fetch_all(&admin)
        .await
        .expect("sessions");
        assert_eq!(sessions, [second], "a new connection wakes the runner too");
        task.abort();
    }
}
