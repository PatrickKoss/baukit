use std::sync::{Arc, Mutex, PoisonError};

use baukit_data_subject::consent::{
    ConsentChange, ConsentError, ConsentPolicy, ConsentRecord, ConsentStore, PolicyVersion, Purpose,
};
use jiff::Timestamp;

/// An in-memory [`ConsentStore`] keyed by account, with a switch that makes writes fail.
#[derive(Clone, Default)]
pub struct MemoryConsentStore {
    rows: Arc<Mutex<Vec<(String, ConsentRecord)>>>,
    failing: Arc<Mutex<bool>>,
}

impl MemoryConsentStore {
    pub fn rows(&self) -> Vec<(String, ConsentRecord)> {
        self.rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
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
    ) -> Result<(), ConsentError> {
        if *self.failing.lock().unwrap_or_else(PoisonError::into_inner) {
            return Err(ConsentError::Store("write refused".into()));
        }
        let mut rows = self.rows.lock().unwrap_or_else(PoisonError::into_inner);
        rows.extend(
            changes
                .iter()
                .map(|change| (account.to_owned(), ConsentRecord::new(change.clone(), at))),
        );
        Ok(())
    }

    async fn history(&self, account: &str) -> Result<Vec<ConsentRecord>, ConsentError> {
        Ok(self
            .rows()
            .into_iter()
            .filter(|(owner, _)| owner == account)
            .map(|(_, record)| record)
            .collect())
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
