//! Startup retries for identity-provider discovery.

use std::{error::Error, future::Future, time::Duration};

use baukit_resilience::startup::{
    RetryAttempt, StartupConnected, StartupError, retry_within_reporting,
};
use url::Url;
#[cfg(test)]
use {baukit_resilience::startup::RETRY_MAX, tokio::time::Instant};

const DEPENDENCY: &str = "identity provider";

/// Why [`retry_within`] gave up.
#[derive(Debug)]
pub(crate) enum RetryFailure<E> {
    /// The error is not worth retrying, such as an issuer mismatch.
    Permanent(E),
    /// Every attempt inside the budget failed; holds the last error.
    Exhausted(E),
}

/// Runs `attempt` through [`baukit_resilience::startup::retry_within`] and
/// logs each retry with the discovery URL and the error's source chain.
pub(crate) async fn retry_within<T, E, F, Fut>(
    discovery_url: &Url,
    budget: Duration,
    is_retryable: impl Fn(&E) -> bool,
    attempt: F,
) -> Result<T, RetryFailure<E>>
where
    E: Error + 'static,
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    let url = loggable_url(discovery_url);
    let log_retry = |retry: &RetryAttempt<'_, E>| {
        let retry_number = retry.attempt.saturating_sub(1);
        let delay_ms = u64::try_from(retry.delay.as_millis()).unwrap_or(u64::MAX);
        let elapsed_ms = u64::try_from(retry.elapsed.as_millis()).unwrap_or(u64::MAX);
        if retry.within_grace() {
            tracing::debug!(
                retry = retry_number,
                delay_ms,
                elapsed_ms,
                discovery_url = %url,
                error = %retry.error_chain(),
                "identity provider discovery failed, retrying"
            );
        } else {
            tracing::warn!(
                retry = retry_number,
                delay_ms,
                elapsed_ms,
                discovery_url = %url,
                error = %retry.error_chain(),
                "identity provider discovery failed, retrying"
            );
        }
    };
    let log_connected = |connected: &StartupConnected| {
        tracing::info!(
            dependency = connected.dependency,
            attempts = connected.attempts,
            elapsed_s = connected.elapsed.as_secs_f64(),
            discovery_url = %url,
            "connected after {} attempts in {:.2} s",
            connected.attempts,
            connected.elapsed.as_secs_f64()
        );
    };
    retry_within_reporting(
        DEPENDENCY,
        budget,
        is_retryable,
        log_retry,
        log_connected,
        attempt,
    )
    .await
    .map_err(|failure| match failure {
        StartupError::Permanent(error) => RetryFailure::Permanent(error),
        StartupError::BudgetExhausted { last, .. } => RetryFailure::Exhausted(last),
    })
}

/// The URL without user info, query or fragment, safe to log and to put in an error.
pub(crate) fn loggable_url(url: &Url) -> String {
    let mut loggable = url.clone();
    let _cannot_have_credentials = loggable.set_username("");
    let _cannot_have_password = loggable.set_password(None);
    loggable.set_query(None);
    loggable.set_fragment(None);
    loggable.into()
}

#[cfg(test)]
mod tests {
    use std::{
        io,
        sync::{
            Arc, Mutex,
            atomic::{AtomicU32, Ordering},
        },
    };

    use tracing::instrument::WithSubscriber as _;

    use super::*;

    fn down() -> io::Error {
        io::Error::new(io::ErrorKind::ConnectionRefused, "down")
    }

    fn url() -> Url {
        Url::parse("https://idp.example/realms/app/.well-known/openid-configuration")
            .expect("static URL")
    }

    #[derive(Debug)]
    struct Discovery(io::Error);

    impl std::fmt::Display for Discovery {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("OIDC discovery failed")
        }
    }

    impl Error for Discovery {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            Some(&self.0)
        }
    }

    #[derive(Clone)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("capture lock").write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn retries_until_success_and_stops_on_permanent_errors() {
        let calls = AtomicU32::new(0);
        let result = retry_within(
            &url(),
            Duration::from_secs(60),
            |error: &io::Error| error.kind() == io::ErrorKind::ConnectionRefused,
            || {
                let call = calls.fetch_add(1, Ordering::SeqCst);
                async move { if call < 3 { Err(down()) } else { Ok(call) } }
            },
        )
        .await;
        assert!(matches!(result, Ok(3)));

        let permanent = retry_within(
            &url(),
            Duration::from_secs(60),
            |_: &io::Error| false,
            || async { Err::<(), _>(io::Error::other("mismatch")) },
        )
        .await;
        assert!(
            matches!(&permanent, Err(RetryFailure::Permanent(error)) if error.to_string() == "mismatch")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn gives_up_with_the_last_error_after_the_budget() {
        let budget = Duration::from_secs(10);
        let started = Instant::now();
        let result = retry_within(
            &url(),
            budget,
            |_: &io::Error| true,
            || async { Err::<(), _>(down()) },
        )
        .await;
        assert!(matches!(result, Err(RetryFailure::Exhausted(_))));
        assert!(started.elapsed() >= budget);
        assert!(started.elapsed() < budget + RETRY_MAX);
    }

    #[tokio::test(start_paused = true)]
    async fn each_retry_logs_the_discovery_url_and_the_root_cause() {
        let output = Arc::new(Mutex::new(Vec::<u8>::new()));
        let writer = Captured(Arc::clone(&output));
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .without_time()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let mut discovery_url = url();
        discovery_url.set_query(Some("client_secret=hidden"));
        let calls = AtomicU32::new(0);
        let result = retry_within(
            &discovery_url,
            Duration::from_secs(60),
            |_: &Discovery| true,
            || {
                let call = calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    if call < 1 {
                        Err(Discovery(down()))
                    } else {
                        Ok(())
                    }
                }
            },
        )
        .with_subscriber(subscriber)
        .await;
        assert!(result.is_ok());
        let logs = String::from_utf8(output.lock().expect("capture lock").clone()).expect("logs");
        assert!(
            logs.contains(
                "discovery_url=https://idp.example/realms/app/.well-known/openid-configuration "
            ),
            "{logs}"
        );
        assert!(logs.contains("error=OIDC discovery failed: down"), "{logs}");
        assert!(!logs.contains("hidden"), "{logs}");
        assert!(logs.contains("DEBUG"), "{logs}");
        assert!(!logs.contains("WARN"), "{logs}");
        assert!(
            logs.contains("INFO") && logs.contains("connected after 2 attempts in "),
            "{logs}"
        );
    }

    #[test]
    fn loggable_urls_drop_credentials_query_and_fragment() {
        let url = Url::parse("https://user:pass@idp.example/realms/app?token=abc#frag")
            .expect("static URL");
        assert_eq!(loggable_url(&url), "https://idp.example/realms/app");
    }
}
