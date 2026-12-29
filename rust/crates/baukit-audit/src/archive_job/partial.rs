use super::AuditArchiveError;

/// After so many failures of a store in a row a call ends, because the store then fails for everything.
const MAX_STORE_FAILURES: u32 = 3;

/// What a call did, and the first error it met on the way.
#[derive(Debug)]
pub(super) struct Partial<T> {
    pub(super) done: T,
    pub(super) error: Option<AuditArchiveError>,
}

impl<T> Partial<T> {
    pub(super) const fn whole(done: T) -> Self {
        Self { done, error: None }
    }

    pub(super) fn into_result(self) -> Result<T, AuditArchiveError> {
        self.error.map_or(Ok(self.done), Err)
    }
}

/// Counts the failures of a store that no success came between.
#[derive(Debug, Default)]
pub(super) struct StoreFailures {
    in_a_row: u32,
}

impl StoreFailures {
    pub(super) const fn passed(&mut self) {
        self.in_a_row = 0;
    }

    /// Whether the next chain would most likely fail too.
    pub(super) const fn add(&mut self, error: &AuditArchiveError) -> bool {
        if error.is_store_failure() {
            self.in_a_row = self.in_a_row.saturating_add(1);
        }
        self.in_a_row >= MAX_STORE_FAILURES
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ArchiveError;

    #[test]
    fn only_failures_in_a_row_end_a_call() {
        let mut failures = StoreFailures::default();
        let failed = AuditArchiveError::Archive(ArchiveError::AlreadyExists);
        assert!(!failures.add(&failed));
        assert!(!failures.add(&failed));
        failures.passed();
        assert!(!failures.add(&failed));
        assert!(!failures.add(&failed));
        assert!(!failures.add(&AuditArchiveError::UnknownStore));
        assert!(failures.add(&failed));
    }
}
