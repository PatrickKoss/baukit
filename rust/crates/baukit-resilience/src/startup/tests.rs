use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

const BUDGET: Duration = Duration::from_secs(10);

#[tokio::test(start_paused = true)]
async fn retries_transient_errors_until_success() {
    let calls = AtomicU32::new(0);
    let result = retry_within(
        "test",
        BUDGET,
        |error: &&str| *error == "down",
        |_| {},
        || {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            async move { if call < 3 { Err("down") } else { Ok(call) } }
        },
    )
    .await;
    assert!(matches!(result, Ok(3)));
}

#[tokio::test(start_paused = true)]
async fn permanent_error_fails_without_waiting() {
    let started = Instant::now();
    let calls = AtomicU32::new(0);
    let result = retry_within(
        "test",
        BUDGET,
        |_: &&str| false,
        |_| {},
        || {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Err::<(), _>("bad password") }
        },
    )
    .await;
    assert!(matches!(
        result,
        Err(StartupError::Permanent("bad password"))
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(started.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn gives_up_with_the_last_error_after_the_budget() {
    let started = Instant::now();
    let mut delays = Vec::new();
    let result = retry_within(
        "postgres",
        BUDGET,
        |_: &&str| true,
        |retry: &RetryAttempt<'_, &str>| delays.push((retry.attempt, retry.delay)),
        || async { Err::<(), _>("down") },
    )
    .await;
    let Err(error) = result else {
        panic!("budget must run out");
    };
    assert!(error.is_budget_exhausted());
    let rendered = error.to_string();
    assert!(
        rendered.starts_with("postgres still unavailable after "),
        "{rendered}"
    );
    assert!(
        rendered.ends_with(" in 10s: down (first error: down)"),
        "{rendered}"
    );
    let StartupError::BudgetExhausted { attempts, .. } = error else {
        panic!("budget exhausted");
    };
    assert!(attempts > 2, "{attempts}");
    assert_eq!(delays.len(), usize::try_from(attempts - 1).expect("small"));
    assert_eq!(delays.first().map(|(attempt, _)| *attempt), Some(1));
    let slept: Duration = delays.iter().map(|(_, delay)| *delay).sum();
    assert_eq!(slept, BUDGET);
    assert!(started.elapsed() >= BUDGET);
    assert!(started.elapsed() <= BUDGET);
}

#[derive(Debug)]
struct Wrapped(&'static str, Option<Box<Wrapped>>);

impl fmt::Display for Wrapped {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

impl Error for Wrapped {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.1
            .as_deref()
            .map(|source| source as &(dyn Error + 'static))
    }
}

#[tokio::test(start_paused = true)]
async fn retries_log_the_source_chain_and_the_budget_keeps_the_first_error() {
    let calls = AtomicU32::new(0);
    let mut logged = Vec::new();
    let result = retry_within(
        "idp",
        BUDGET,
        |_: &Wrapped| true,
        |retry: &RetryAttempt<'_, Wrapped>| logged.push(retry.error_chain().to_string()),
        || {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            let cause = if call == 0 {
                "dns lookup failed"
            } else {
                "connection refused"
            };
            async move {
                Err::<(), _>(Wrapped(
                    "discovery failed",
                    Some(Box::new(Wrapped(cause, None))),
                ))
            }
        },
    )
    .await;
    assert_eq!(
        logged.first().map(String::as_str),
        Some("discovery failed: dns lookup failed")
    );
    assert_eq!(
        logged.last().map(String::as_str),
        Some("discovery failed: connection refused")
    );
    let Err(StartupError::BudgetExhausted { first, last, .. }) = result else {
        panic!("budget must run out");
    };
    let first = first.expect("more than one attempt");
    assert_eq!(
        ErrorChain(&first).to_string(),
        "discovery failed: dns lookup failed"
    );
    assert_eq!(
        ErrorChain(&last).to_string(),
        "discovery failed: connection refused"
    );
}

#[test]
fn a_database_error_in_the_chain_shows_no_value_of_a_row() {
    const VALUE: &str = "a private note";
    let failed = StartupError::Permanent(baukit_test::rejected_value_error(VALUE));
    assert!(failed.to_string().contains(VALUE));
    assert_eq!(
        ErrorChain(&failed).to_string(),
        "startup connect failed: SQLSTATE 22P02"
    );
}

#[tokio::test(start_paused = true)]
async fn attempts_after_the_grace_leave_it_and_a_retried_success_is_reported() {
    let calls = AtomicU32::new(0);
    let mut graces = Vec::new();
    let mut connected = None;
    let result = retry_within_reporting(
        "test",
        BUDGET,
        |_: &&str| true,
        |retry: &RetryAttempt<'_, &str>| graces.push(retry.within_grace()),
        |report: &StartupConnected| connected = Some(*report),
        || {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            async move {
                if call == 0 {
                    return Err("refused");
                }
                tokio::time::sleep(STARTUP_GRACE).await;
                if call < 2 { Err("refused") } else { Ok(()) }
            }
        },
    )
    .await;
    assert!(result.is_ok());
    assert_eq!(graces, [true, false]);
    let connected = connected.expect("a retried success is reported");
    assert_eq!(connected.attempts, 3);
    assert!(connected.elapsed >= STARTUP_GRACE * 2);
}

#[tokio::test(start_paused = true)]
async fn a_first_try_success_is_not_reported() {
    let mut reported = false;
    let result = retry_within_reporting(
        "test",
        BUDGET,
        |_: &&str| true,
        |_| {},
        |_| reported = true,
        || async { Ok::<_, &str>(()) },
    )
    .await;
    assert!(result.is_ok());
    assert!(!reported);
}
