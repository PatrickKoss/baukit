use std::sync::{Arc, Mutex, PoisonError};

use jiff::Timestamp;

use super::{ConsentChange, ConsentError, ConsentRecord, ConsentStore};

/// A [`ConsentStore`] in process memory, for tests and single-process tools. Clones share rows.
#[derive(Clone, Debug, Default)]
pub struct InMemoryConsentStore {
    rows: Arc<Mutex<Vec<(String, ConsentRecord)>>>,
}

impl InMemoryConsentStore {
    /// Every row as `(account, record)`, in append order.
    #[must_use]
    pub fn rows(&self) -> Vec<(String, ConsentRecord)> {
        self.rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Removes the rows of `account`, as erasure does, and returns how many went.
    pub fn erase(&self, account: &str) -> usize {
        let mut rows = self.rows.lock().unwrap_or_else(PoisonError::into_inner);
        let before = rows.len();
        rows.retain(|(owner, _)| owner != account);
        before - rows.len()
    }
}

impl ConsentStore for InMemoryConsentStore {
    async fn record(
        &self,
        account: &str,
        changes: &[ConsentChange],
        at: Timestamp,
    ) -> Result<(), ConsentError> {
        let mut rows = self.rows.lock().unwrap_or_else(PoisonError::into_inner);
        rows.extend(
            changes
                .iter()
                .map(|change| (account.to_owned(), ConsentRecord::new(change.clone(), at))),
        );
        Ok(())
    }

    async fn history(&self, account: &str) -> Result<Vec<ConsentRecord>, ConsentError> {
        let rows = self.rows.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(rows
            .iter()
            .filter(|(owner, _)| owner == account)
            .map(|(_, record)| record.clone())
            .collect())
    }
}
