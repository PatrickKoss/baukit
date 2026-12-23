use std::sync::{Arc, Mutex, PoisonError};

use baukit_data_subject::consent::{
    ConsentChange, ConsentError, ConsentPolicy, ConsentRecord, ConsentStore, InMemoryConsentStore,
    PolicyVersion, Purpose,
};
use jiff::Timestamp;

/// An [`InMemoryConsentStore`] with a switch that makes writes fail.
#[derive(Clone, Default)]
pub struct MemoryConsentStore {
    inner: InMemoryConsentStore,
    failure: Arc<Mutex<Option<Failure>>>,
}

impl MemoryConsentStore {
    pub fn rows(&self) -> Vec<(String, ConsentRecord)> {
        self.inner.rows()
    }

    pub fn fail_writes(&self) {
        self.fail_with(|| "write refused".into());
    }

    /// Every later write fails with the error of `failure`.
    pub fn fail_with(&self, failure: Failure) {
        *self.failure.lock().unwrap_or_else(PoisonError::into_inner) = Some(failure);
    }
}

impl ConsentStore for MemoryConsentStore {
    async fn record(
        &self,
        account: &str,
        changes: &[ConsentChange],
        at: Timestamp,
    ) -> Result<usize, ConsentError> {
        let failure = *self.failure.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(failure) = failure {
            return Err(ConsentError::Store(failure()));
        }
        self.inner.record(account, changes, at).await
    }

    async fn history(&self, account: &str) -> Result<Vec<ConsentRecord>, ConsentError> {
        self.inner.history(account).await
    }
}

pub type Failure = fn() -> Box<dyn std::error::Error + Send + Sync>;
pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub fn purpose(value: &str) -> TestResult<Purpose> {
    Ok(Purpose::new(value)?)
}

pub fn version(value: &str) -> TestResult<PolicyVersion> {
    Ok(PolicyVersion::new(value)?)
}

/// Purposes `necessary` (exempt), `analytics`, `sale` and `share` (both covered by GPC).
pub fn policy() -> TestResult<ConsentPolicy> {
    let purposes = ["necessary", "analytics", "sale", "share"]
        .into_iter()
        .map(purpose)
        .collect::<TestResult<_>>()?;
    Ok(ConsentPolicy::new(
        version("2026-12")?,
        purposes,
        [purpose("necessary")?].into(),
        [purpose("sale")?, purpose("share")?].into(),
    )?)
}
