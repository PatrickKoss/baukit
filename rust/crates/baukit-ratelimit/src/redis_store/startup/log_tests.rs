use std::{
    io::{self, Write},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use baukit_resilience::startup::{RetryAttempt, STARTUP_GRACE, StartupConnected};

use super::{DEPENDENCY, log_connected, log_retry};
use crate::RateLimitStoreError;

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    fn text(&self) -> String {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn captured(emit: impl FnOnce()) -> String {
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    baukit_test::with_capture(subscriber, emit);
    captured.text()
}

fn refused_at(elapsed: Duration) -> String {
    let error = RateLimitStoreError::new(redis::RedisError::from(io::Error::from(
        io::ErrorKind::ConnectionRefused,
    )));
    captured(|| {
        log_retry(&RetryAttempt {
            dependency: DEPENDENCY,
            attempt: 1,
            delay: Duration::from_millis(250),
            error: &error,
            elapsed,
        });
    })
}

#[test]
fn a_refusal_inside_the_grace_is_not_a_warning() {
    let log = refused_at(Duration::from_millis(400));
    assert!(log.contains("DEBUG"), "{log}");
    assert!(!log.contains("WARN"), "{log}");
}

#[test]
fn a_refusal_after_the_grace_is_a_warning() {
    let log = refused_at(STARTUP_GRACE);
    assert!(log.contains("WARN"), "{log}");
}

#[test]
fn a_retried_connect_logs_one_info_line() {
    let log = captured(|| {
        log_connected(&StartupConnected {
            dependency: DEPENDENCY,
            attempts: 3,
            elapsed: Duration::from_millis(600),
        });
    });
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(log.contains("INFO"), "{log}");
    assert!(log.contains("connected after retries"), "{log}");
    assert!(log.contains("attempts=3"), "{log}");
    assert!(log.contains("elapsed_s=0.6"), "{log}");
}
