//! Keeps one usable connection that was opened with the current credentials and CA file.

use std::{
    sync::{
        Arc, PoisonError, RwLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use baukit_resilience::{Backoff, Rng, SplitMixRng};
use redis::FromRedisValue;
use tokio::sync::Mutex;
use tracing::Instrument as _;

use super::{
    DEPENDENCY, RedisConnectionSettings,
    connection::{Mode, OpenConnection, open_connection},
};
use crate::RateLimitStoreError;

const REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const RECONNECT_INITIAL: Duration = Duration::from_millis(500);
const RECONNECT_MAX: Duration = Duration::from_secs(30);

/// The connection that all clones of a store share.
///
/// A task replaces the connection when the settings change. It ends when the last clone drops.
pub(super) struct Link {
    settings: RedisConnectionSettings,
    current: RwLock<Option<Arc<OpenConnection>>>,
    opening: Mutex<LastFailure>,
    attempts: AtomicU64,
}

/// Why the last attempt to open a connection failed, `None` after a success.
type LastFailure = Option<String>;

impl Link {
    pub(super) async fn connect(
        settings: &RedisConnectionSettings,
    ) -> Result<Arc<Self>, RateLimitStoreError> {
        let connection = open_connection(settings.view().await?).await?;
        let link = Self::new(settings.clone(), Some(Arc::new(connection)));
        tokio::spawn(follow_settings(Arc::downgrade(&link)).in_current_span());
        Ok(link)
    }

    /// Returns a link without a connection and keeps trying to open one.
    pub(super) fn degraded(settings: RedisConnectionSettings) -> Arc<Self> {
        let link = Self::new(settings, None);
        let weak = Arc::downgrade(&link);
        tokio::spawn(
            async move {
                connect_late(&weak).await;
                follow_settings(weak).await;
            }
            .in_current_span(),
        );
        link
    }

    fn new(settings: RedisConnectionSettings, current: Option<Arc<OpenConnection>>) -> Arc<Self> {
        Arc::new(Self {
            settings,
            current: RwLock::new(current),
            opening: Mutex::new(None),
            attempts: AtomicU64::new(0),
        })
    }

    pub(super) fn mode(&self) -> Option<Mode> {
        self.current().map(|connection| connection.mode)
    }

    /// Sends `command` once. A failed command is never sent again, because it may have run.
    pub(super) async fn query<T: FromRedisValue>(
        &self,
        command: &redis::Cmd,
    ) -> Result<T, RateLimitStoreError> {
        let open = self.usable().await?;
        command
            .query_async(&mut open.connection.clone())
            .await
            .map_err(|error| {
                open.note_failure(&error);
                RateLimitStoreError::new(error)
            })
    }

    fn current(&self) -> Option<Arc<OpenConnection>> {
        self.current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Returns the current connection, or opens a new one when the server closed it.
    ///
    /// Commands that wait for the same attempt share its failure. Otherwise they would wait for
    /// one connect timeout after the other.
    async fn usable(&self) -> Result<Arc<OpenConnection>, RateLimitStoreError> {
        let current = self.current().ok_or_else(|| {
            RateLimitStoreError::unavailable("Redis rate-limit store is not connected yet")
        })?;
        if current.is_usable() {
            return Ok(current);
        }
        let attempts_before = self.attempts.load(Ordering::Acquire);
        let mut last_failure = self.opening.lock().await;
        if let Some(current) = self.current().filter(|current| current.is_usable()) {
            return Ok(current);
        }
        match &*last_failure {
            Some(failure) if self.attempts.load(Ordering::Acquire) != attempts_before => {
                Err(RateLimitStoreError::unavailable(failure))
            }
            _ => self.open(&mut last_failure).await,
        }
    }

    /// Opens a connection with the current settings. The old one stays when that fails.
    async fn open(
        &self,
        last_failure: &mut LastFailure,
    ) -> Result<Arc<OpenConnection>, RateLimitStoreError> {
        let opened = match self.settings.view().await {
            Ok(settings) => open_connection(settings).await,
            Err(error) => Err(error),
        };
        self.attempts.fetch_add(1, Ordering::AcqRel);
        match opened {
            Ok(connection) => {
                let connection = Arc::new(connection);
                *self.current.write().unwrap_or_else(PoisonError::into_inner) =
                    Some(Arc::clone(&connection));
                *last_failure = None;
                Ok(connection)
            }
            Err(error) => {
                *last_failure = Some(error.to_string());
                Err(error)
            }
        }
    }

    /// Replaces the connection when it was opened with older settings.
    async fn refresh(&self) -> Result<bool, RateLimitStoreError> {
        let version = self.settings.view().await?.version;
        let mut last_failure = self.opening.lock().await;
        if self
            .current()
            .is_some_and(|current| current.version == version)
        {
            return Ok(false);
        }
        self.open(&mut last_failure).await.map(|_| true)
    }
}

async fn follow_settings(link: Weak<Link>) {
    let mut reported = None;
    loop {
        tokio::time::sleep(REFRESH_INTERVAL).await;
        let Some(link) = link.upgrade() else { return };
        match link.refresh().await {
            Ok(false) => reported = None,
            Ok(true) => {
                reported = None;
                tracing::info!(
                    dependency = DEPENDENCY,
                    "rate-limit store uses the new credentials"
                );
            }
            Err(error) => {
                let failure = Some((link.settings.generation(), error.to_string()));
                if reported != failure {
                    tracing::warn!(
                        dependency = DEPENDENCY,
                        %error,
                        "cannot connect with the new Redis credentials, keeping the old connection"
                    );
                    reported = failure;
                }
            }
        }
    }
}

async fn connect_late(link: &Weak<Link>) {
    let backoff = Backoff::new(RECONNECT_INITIAL, RECONNECT_MAX);
    let mut jitter = SplitMixRng::from_entropy();
    let mut attempt = 0_u32;
    loop {
        let delay = backoff
            .next_delay(attempt, &mut jitter as &mut dyn Rng)
            .max(RECONNECT_INITIAL);
        tokio::time::sleep(delay).await;
        let Some(link) = link.upgrade() else { return };
        attempt = attempt.saturating_add(1);
        match link.refresh().await {
            Ok(_) => {
                tracing::info!(
                    dependency = DEPENDENCY,
                    attempt,
                    "rate-limit store connected"
                );
                return;
            }
            Err(error) => tracing::warn!(
                dependency = DEPENDENCY,
                attempt,
                %error,
                "rate-limit store still unavailable"
            ),
        }
    }
}
