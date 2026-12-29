use std::{collections::BTreeMap, num::NonZeroU32};

use baukit_auth::credential_usage::{
    CredentialLimits, GrantLimitReached, Spend, SpendHold, spend_fits, usage_day,
};
use jiff::{Timestamp, civil::Date};
use uuid::Uuid;

/// In-memory count of the writes and the spending of each credential, for a product fake that enforces
/// daily limits like `Caller::recheck` and `Caller::reserve_spend`.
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
    days: BTreeMap<CredentialDay, Used>,
    holds: BTreeMap<(Uuid, Uuid), Hold>,
}

/// The owner, the credential and the day.
type CredentialDay = (Uuid, Uuid, Date);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Used {
    writes: u64,
    spent: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Hold {
    credential_id: Uuid,
    day: Date,
    units: u32,
    returned: bool,
}

/// Why [`InMemoryCredentialUsage::reserve_spend`] refused, like the variants of `RecheckError` with
/// these names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SpendRefusal {
    /// The credential reached its daily limit of writes or of spending.
    LimitReached(GrantLimitReached),
    /// The operation ID belongs to another spend, or to one that was returned.
    OperationReused,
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
        if let Some(limit) = limit
            && self.writes(owner_id, credential_id, now) >= u64::from(limit.get())
        {
            return Err(GrantLimitReached::new(limit, now));
        }
        self.day_of(owner_id, credential_id, now).writes += 1;
        Ok(())
    }

    /// Counts one write and the units of `spend` on the day of `now` in UTC, once per operation ID.
    ///
    /// # Errors
    ///
    /// Returns [`SpendRefusal`] and counts nothing when a limit is reached or the operation ID was
    /// used for another spend.
    pub fn reserve_spend(
        &mut self,
        owner_id: Uuid,
        credential_id: Uuid,
        spend: Spend,
        limits: CredentialLimits,
        now: Timestamp,
    ) -> Result<SpendHold, SpendRefusal> {
        let hold = Hold {
            credential_id,
            day: usage_day(now),
            units: spend.units,
            returned: false,
        };
        let key = (owner_id, spend.operation_id);
        if let Some(stored) = self.holds.get(&key).filter(|_| spend.units > 0) {
            let day = stored.day;
            return if *stored == (Hold { day, ..hold }) {
                Ok(SpendHold::Repeated)
            } else {
                Err(SpendRefusal::OperationReused)
            };
        }
        let refused = |spent| {
            let limit = limits.spend_limit_per_day.filter(|_| spend.units > 0)?;
            let refusal = GrantLimitReached::for_spend(limit, now);
            (!spend_fits(spent, spend.units, limit)).then_some(SpendRefusal::LimitReached(refusal))
        };
        if let Some(refusal) = refused(0) {
            return Err(refusal);
        }
        let mut counted = self.clone();
        counted
            .count_write(owner_id, credential_id, limits.write_limit_per_day, now)
            .map_err(SpendRefusal::LimitReached)?;
        if let Some(refusal) = refused(counted.spent(owner_id, credential_id, now)) {
            return Err(refusal);
        }
        *self = counted;
        if spend.units == 0 {
            return Ok(SpendHold::Uncounted);
        }
        self.day_of(owner_id, credential_id, now).spent += u64::from(spend.units);
        self.holds.insert(key, hold);
        Ok(SpendHold::Counted)
    }

    /// Gives the units of an operation back to the day on which they were counted.
    ///
    /// Returns `false` and changes nothing when they were returned before or never counted.
    pub fn return_spend(&mut self, owner_id: Uuid, operation_id: Uuid) -> bool {
        let Some(hold) = self
            .holds
            .get_mut(&(owner_id, operation_id))
            .filter(|hold| !hold.returned)
        else {
            return false;
        };
        hold.returned = true;
        let day = (owner_id, hold.credential_id, hold.day);
        self.days.entry(day).or_default().spent -= u64::from(hold.units);
        true
    }

    /// Returns how many writes of the credential count on the day of `now` in UTC.
    #[must_use]
    pub fn writes(&self, owner_id: Uuid, credential_id: Uuid, now: Timestamp) -> u64 {
        self.used(owner_id, credential_id, now).writes
    }

    /// Returns how many units of the credential count on the day of `now` in UTC.
    #[must_use]
    pub fn spent(&self, owner_id: Uuid, credential_id: Uuid, now: Timestamp) -> u64 {
        self.used(owner_id, credential_id, now).spent
    }

    fn used(&self, owner_id: Uuid, credential_id: Uuid, now: Timestamp) -> Used {
        let day = (owner_id, credential_id, usage_day(now));
        self.days.get(&day).copied().unwrap_or_default()
    }

    fn day_of(&mut self, owner_id: Uuid, credential_id: Uuid, now: Timestamp) -> &mut Used {
        let day = (owner_id, credential_id, usage_day(now));
        self.days.entry(day).or_default()
    }
}
