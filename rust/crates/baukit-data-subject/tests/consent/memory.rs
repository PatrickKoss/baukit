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
    failing: Arc<Mutex<bool>>,
}

impl MemoryConsentStore {
    pub fn rows(&self) -> Vec<(String, ConsentRecord)> {
        self.inner.rows()
    }

    pub fn fail_writes(&self) {
        *self.failing.lock().unwrap_or_else(PoisonError::into_inner) = true;
    }
}

impl ConsentStore for MemoryConsentStore {
    async fn record(
        &self,
        account: &str,
        changes: &[ConsentChange],
        at: Timestamp,
    ) -> Result<usize, ConsentError> {
        if *self.failing.lock().unwrap_or_else(PoisonError::into_inner) {
            return Err(ConsentError::Store("write refused".into()));
        }
        self.inner.record(account, changes, at).await
    }

    async fn history(&self, account: &str) -> Result<Vec<ConsentRecord>, ConsentError> {
        self.inner.history(account).await
    }
}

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
