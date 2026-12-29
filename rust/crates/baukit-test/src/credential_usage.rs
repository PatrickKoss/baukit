use std::{collections::BTreeMap, num::NonZeroU32};

use baukit_auth::credential_usage::{GrantLimitReached, usage_day};
use jiff::{Timestamp, civil::Date};
use uuid::Uuid;

/// In-memory count of the writes of each credential, for a product fake that enforces daily limits
/// like `Caller::recheck`.
///
/// It is a plain value, so a fake transaction works on a clone and keeps it only when it commits.
///
/// ```
/// use std::num::NonZeroU32;
///
/// use baukit_test::InMemoryCredentialUsage;
/// use jiff::Timestamp;
/// use uuid::Uuid;
///
/// let (owner_id, token_id) = (Uuid::now_v7(), Uuid::now_v7());
/// let (limit, now) = (Some(NonZeroU32::MIN), Timestamp::UNIX_EPOCH);
/// let committed = InMemoryCredentialUsage::new();
///
/// let mut rolled_back = committed.clone();
/// assert!(rolled_back.count_write(owner_id, token_id, limit, now).is_ok());
///
/// let mut transaction = committed.clone();
/// assert!(transaction.count_write(owner_id, token_id, limit, now).is_ok());
/// assert!(transaction.count_write(owner_id, token_id, limit, now).is_err());
/// ```
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct InMemoryCredentialUsage {
    writes: BTreeMap<(Uuid, Uuid, Date), u64>,
}

impl InMemoryCredentialUsage {
    /// Creates an empty count.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Counts one write of the credential on the day of `now` in UTC.
    ///
    /// # Errors
    ///
    /// Returns [`GrantLimitReached`] and counts nothing when the day already has `limit` writes.
    pub fn count_write(
        &mut self,
        owner_id: Uuid,
        credential_id: Uuid,
        limit: Option<NonZeroU32>,
        now: Timestamp,
    ) -> Result<(), GrantLimitReached> {
        let key = (owner_id, credential_id, usage_day(now));
        let writes = self.writes.get(&key).copied().unwrap_or(0);
        if let Some(limit) = limit
            && writes >= u64::from(limit.get())
        {
            return Err(GrantLimitReached::new(limit, now));
        }
        self.writes.insert(key, writes + 1);
        Ok(())
    }

    /// Returns how many writes of the credential count on the day of `now` in UTC.
    #[must_use]
    pub fn writes(&self, owner_id: Uuid, credential_id: Uuid, now: Timestamp) -> u64 {
        let key = (owner_id, credential_id, usage_day(now));
        self.writes.get(&key).copied().unwrap_or(0)
    }
}
