use std::{pin::pin, time::Duration};

use baukit_resilience::{Backoff, SplitMixRng};
use baukit_runtime::{Panicked, ShutdownToken, catch_panic};
use sqlx::{PgPool, postgres::PgListener};
use tokio::task::JoinHandle;
use tracing::Instrument as _;

use crate::JobWakeup;

/// Channel the store notifies on every inserted or requeued job.
pub const JOB_ENQUEUED_CHANNEL: &str = "job_enqueued";

const RECONNECT_INITIAL: Duration = Duration::from_millis(250);
const RECONNECT_MAX: Duration = Duration::from_secs(30);

/// Spawns a task that turns `NOTIFY job_enqueued` into [`JobWakeup::wake`].
///
/// The task keeps one connection of `pool` for as long as it listens. Behind a
/// transaction-mode pooler such as PgBouncer, `LISTEN` misses every
/// notification, so pass a pool that connects to PostgreSQL directly, for
/// example one built from `baukit_config::DatabaseConfig::listener_config`
/// with `listen_url` set.
///
/// A lost connection, or a panic while it listens, wakes the runner once, because notifications sent
/// meanwhile are gone, and reconnects with jittered backoff capped at 30 s.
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
                () = listen_forever(Notifications { pool, wakeup: wakeup.clone() }, &wakeup) => {}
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
                tracing::warn!(%error, "job enqueue listener failed; polling continues");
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
}

impl Listen for Notifications {
    async fn until_lost(&mut self, failures: &mut u32) -> Result<(), sqlx::Error> {
        let mut listener = PgListener::connect_with(&self.pool).await?;
        listener.eager_reconnect(false);
        listener.listen(JOB_ENQUEUED_CHANNEL).await?;
        while listener.try_recv().await?.is_some() {
            *failures = 0;
            self.wakeup.wake();
        }
        Ok(())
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
}
