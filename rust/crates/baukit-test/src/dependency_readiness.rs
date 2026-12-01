use std::{future::Future, time::Duration};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use serde_json::Value;
use tower::ServiceExt as _;

use crate::{FaultError, PostgresFault, RedisFault};

const READYZ: &str = "/readyz";
const BODY_LIMIT: usize = 64 * 1024;
const DEFAULT_BUDGET: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(250);
const PASS: &str = "pass";

/// A dependency the test can take down and bring back.
///
/// [`PostgresFault`] and [`RedisFault`] implement it for the container fixtures.
pub trait DependencyFault {
    /// Makes the dependency unreachable.
    fn stop(&self) -> impl Future<Output = Result<(), FaultError>>;
    /// Brings the dependency back and waits until it accepts work.
    fn start(&self) -> impl Future<Output = Result<(), FaultError>>;
}

impl DependencyFault for PostgresFault<'_> {
    fn stop(&self) -> impl Future<Output = Result<(), FaultError>> {
        Self::stop(self)
    }

    fn start(&self) -> impl Future<Output = Result<(), FaultError>> {
        Self::start(self)
    }
}

impl DependencyFault for RedisFault<'_> {
    fn stop(&self) -> impl Future<Output = Result<(), FaultError>> {
        Self::stop(self)
    }

    fn start(&self) -> impl Future<Output = Result<(), FaultError>> {
        Self::start(self)
    }
}

/// The readiness check that must fail while one dependency is down.
#[derive(Clone, Debug)]
pub struct DependencyReadinessCase {
    check: String,
    budget: Duration,
}

impl DependencyReadinessCase {
    /// Expects the readiness check registered as `check` to fail while the dependency is down.
    #[must_use]
    pub fn new(check: impl Into<String>) -> Self {
        Self {
            check: check.into(),
            budget: DEFAULT_BUDGET,
        }
    }

    /// How long readiness may take to fail after the stop, and to pass after the start.
    /// Defaults to 60 seconds.
    #[must_use]
    pub const fn budget(mut self, budget: Duration) -> Self {
        self.budget = budget;
        self
    }
}

/// Why a dependency outage did not show up in readiness as expected.
#[derive(Debug, thiserror::Error)]
pub enum DependencyReadinessError {
    /// `/readyz` did not answer with a readiness document.
    #[error("`/readyz` did not answer with a readiness document: {0}")]
    Probe(String),
    /// No readiness check has the expected name.
    #[error("no readiness check is named `{0}`")]
    UnknownCheck(String),
    /// Readiness failed before the dependency was stopped.
    #[error("readiness was not passing before `{0}` was stopped")]
    NotReadyBefore(String),
    /// The named check kept passing while the dependency was down.
    #[error("readiness check `{check}` kept passing for {budget:?} after its dependency stopped")]
    StillPassing {
        /// The check name.
        check: String,
        /// How long the helper waited.
        budget: Duration,
    },
    /// Readiness did not pass again after the dependency came back.
    #[error("readiness did not pass within {budget:?} after `{check}` came back")]
    NoRecovery {
        /// The check name.
        check: String,
        /// How long the helper waited.
        budget: Duration,
    },
    /// The dependency could not be stopped or started.
    #[error(transparent)]
    Fault(#[from] FaultError),
}

/// Stops one dependency and checks that readiness fails with the named check.
///
/// `ops` is the operations router. The helper requires `/readyz` to pass and
/// list `case`'s check, stops the dependency, waits until `/readyz` answers
/// 503 with that check failed or timed out, starts the dependency again and
/// waits until `/readyz` passes. Call it once per dependency container.
///
/// # Errors
///
/// Returns the first expectation that did not hold.
pub async fn check_dependency_readiness(
    ops: &Router,
    case: &DependencyReadinessCase,
    dependency: &impl DependencyFault,
) -> Result<(), DependencyReadinessError> {
    let before = probe(ops).await?;
    let Some(status) = check_status(&before.body, &case.check) else {
        return Err(DependencyReadinessError::UnknownCheck(case.check.clone()));
    };
    if before.status != StatusCode::OK || status != PASS {
        return Err(DependencyReadinessError::NotReadyBefore(case.check.clone()));
    }
    dependency.stop().await?;
    let failed = wait_for(ops, case.budget, |readiness| {
        readiness.status == StatusCode::SERVICE_UNAVAILABLE
            && check_status(&readiness.body, &case.check).is_some_and(|status| status != PASS)
    })
    .await?;
    let restarted = dependency.start().await;
    if !failed {
        return Err(DependencyReadinessError::StillPassing {
            check: case.check.clone(),
            budget: case.budget,
        });
    }
    restarted?;
    let recovered = wait_for(ops, case.budget, |readiness| {
        readiness.status == StatusCode::OK
    })
    .await?;
    if !recovered {
        return Err(DependencyReadinessError::NoRecovery {
            check: case.check.clone(),
            budget: case.budget,
        });
    }
    Ok(())
}

/// Panics with the error [`check_dependency_readiness`] returns.
pub async fn assert_dependency_readiness(
    ops: &Router,
    case: &DependencyReadinessCase,
    dependency: &impl DependencyFault,
) {
    if let Err(error) = check_dependency_readiness(ops, case, dependency).await {
        panic!("dependency readiness failed: {error}");
    }
}

struct Readiness {
    status: StatusCode,
    body: Value,
}

async fn probe(ops: &Router) -> Result<Readiness, DependencyReadinessError> {
    let request = Request::get(READYZ)
        .body(Body::empty())
        .map_err(|error| DependencyReadinessError::Probe(error.to_string()))?;
    let Ok(response) = ops.clone().oneshot(request).await;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), BODY_LIMIT)
        .await
        .map_err(|error| DependencyReadinessError::Probe(error.to_string()))?;
    let body = serde_json::from_slice(&bytes)
        .map_err(|error| DependencyReadinessError::Probe(error.to_string()))?;
    Ok(Readiness { status, body })
}

async fn wait_for(
    ops: &Router,
    budget: Duration,
    reached: impl Fn(&Readiness) -> bool,
) -> Result<bool, DependencyReadinessError> {
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        if reached(&probe(ops).await?) {
            return Ok(true);
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

fn check_status<'a>(body: &'a Value, name: &str) -> Option<&'a str> {
    body.get("checks")?
        .as_array()?
        .iter()
        .find(|check| check.get("name").and_then(Value::as_str) == Some(name))?
        .get("status")?
        .as_str()
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    use baukit_ops::{OpsRouter, ReadinessError, ReadinessRegistry};
    use baukit_telemetry::{DeploymentEnvironment, ProcessKind, ServiceIdentity};

    use super::*;

    const FAST: Duration = Duration::from_millis(600);

    #[derive(Clone, Default)]
    struct Switch {
        down: Arc<AtomicBool>,
        ignores_stop: bool,
        stays_down: bool,
    }

    impl DependencyFault for Switch {
        async fn stop(&self) -> Result<(), FaultError> {
            if !self.ignores_stop {
                self.down.store(true, Ordering::SeqCst);
            }
            Ok(())
        }

        async fn start(&self) -> Result<(), FaultError> {
            if !self.stays_down {
                self.down.store(false, Ordering::SeqCst);
            }
            Ok(())
        }
    }

    fn ops_router(check: &str, dependency: &Switch) -> Router {
        let readiness = ReadinessRegistry::new();
        let down = Arc::clone(&dependency.down);
        readiness
            .register_fn_default(check, move || {
                let down = down.load(Ordering::SeqCst);
                async move {
                    if down {
                        Err(ReadinessError::new("dependency is unavailable"))
                    } else {
                        Ok(())
                    }
                }
            })
            .expect("check registers");
        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        let identity = ServiceIdentity::new(
            "test-product",
            ProcessKind::Api,
            "1.0.0",
            "abc123",
            DeploymentEnvironment::Local,
        );
        OpsRouter::new(identity, recorder.handle())
            .with_readiness(readiness)
            .into_router()
    }

    #[tokio::test]
    async fn a_dependency_wired_to_its_check_passes() {
        let dependency = Switch::default();
        let ops = ops_router("postgres", &dependency);
        let case = DependencyReadinessCase::new("postgres").budget(FAST);
        let result = check_dependency_readiness(&ops, &case, &dependency).await;
        assert!(result.is_ok(), "{result:?}");
        assert!(!dependency.down.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn an_unregistered_check_fails() {
        let dependency = Switch::default();
        let ops = ops_router("postgres", &dependency);
        let case = DependencyReadinessCase::new("redis").budget(FAST);
        let result = check_dependency_readiness(&ops, &case, &dependency).await;
        assert!(
            matches!(&result, Err(DependencyReadinessError::UnknownCheck(name)) if name == "redis"),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn a_check_that_ignores_its_dependency_fails() {
        let dependency = Switch {
            ignores_stop: true,
            ..Switch::default()
        };
        let ops = ops_router("postgres", &dependency);
        let case = DependencyReadinessCase::new("postgres").budget(FAST);
        let result = check_dependency_readiness(&ops, &case, &dependency).await;
        assert!(
            matches!(&result, Err(DependencyReadinessError::StillPassing { check, .. }) if check == "postgres"),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn readiness_that_never_recovers_fails() {
        let dependency = Switch {
            stays_down: true,
            ..Switch::default()
        };
        let ops = ops_router("postgres", &dependency);
        let case = DependencyReadinessCase::new("postgres").budget(FAST);
        let result = check_dependency_readiness(&ops, &case, &dependency).await;
        assert!(
            matches!(&result, Err(DependencyReadinessError::NoRecovery { .. })),
            "{result:?}"
        );
    }
}
