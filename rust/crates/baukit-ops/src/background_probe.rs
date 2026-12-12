//! The result of a dependency probe that runs in the background instead of on every `/readyz`.

use std::sync::{Arc, PoisonError, RwLock};

use crate::{ReadinessCheck, ReadinessError};

const NOT_PROBED: &str = "not probed yet";

/// The results of a probe that a background loop runs. Clones share them.
///
/// Use it for a dependency that must accept the process once at startup, such as a credential for
/// another service, and whose later refusal must not take down pods that work. Register
/// [`Self::first_success`] as a gating check and [`Self::latest`] as a diagnostic check under
/// another name. Neither calls the dependency, so `/readyz` costs it no request.
///
/// ```
/// use baukit_ops::{BackgroundProbe, ReadinessRegistry};
///
/// let readiness = ReadinessRegistry::new();
/// let probe = BackgroundProbe::new();
/// readiness.register_default("payments", probe.first_success())?;
/// readiness.register_diagnostic_default("payments_probe", probe.latest())?;
/// // The loop that calls the dependency records each result.
/// probe.record(Ok(()));
/// # Ok::<(), baukit_ops::RegistrationError>(())
/// ```
#[derive(Clone, Debug, Default)]
pub struct BackgroundProbe {
    results: Arc<RwLock<Results>>,
}

#[derive(Debug, Default)]
struct Results {
    passed_once: bool,
    latest: Option<Result<(), ReadinessError>>,
}

impl BackgroundProbe {
    /// A probe without a result. Both checks fail until the first [`Self::record`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores the result of one probe run.
    pub fn record(&self, result: Result<(), ReadinessError>) {
        let mut results = self.results.write().unwrap_or_else(PoisonError::into_inner);
        results.passed_once |= result.is_ok();
        results.latest = Some(result);
    }

    /// A check that fails until one probe run passed and passes from then on.
    #[must_use]
    pub fn first_success(&self) -> FirstSuccess {
        FirstSuccess(self.clone())
    }

    /// A check with the result of the latest probe run.
    #[must_use]
    pub fn latest(&self) -> LatestResult {
        LatestResult(self.clone())
    }

    fn passed_once(&self) -> bool {
        self.results
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .passed_once
    }

    fn latest_result(&self) -> Result<(), ReadinessError> {
        self.results
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .latest
            .clone()
            .unwrap_or_else(|| Err(ReadinessError::new(NOT_PROBED)))
    }
}

/// The check of [`BackgroundProbe::first_success`].
#[derive(Clone, Debug)]
pub struct FirstSuccess(BackgroundProbe);

impl ReadinessCheck for FirstSuccess {
    async fn check(&self) -> Result<(), ReadinessError> {
        if self.0.passed_once() {
            return Ok(());
        }
        self.0.latest_result()
    }
}

/// The check of [`BackgroundProbe::latest`].
#[derive(Clone, Debug)]
pub struct LatestResult(BackgroundProbe);

impl ReadinessCheck for LatestResult {
    async fn check(&self) -> Result<(), ReadinessError> {
        self.0.latest_result()
    }
}
