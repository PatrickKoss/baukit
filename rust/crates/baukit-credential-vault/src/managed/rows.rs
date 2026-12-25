use std::{collections::BTreeMap, future::Future};

use super::{ManagedKeyError, RingKeys};

/// The most rows that one transaction seals again.
pub const RESEAL_BATCH_SIZE: u32 = 100;

/// What [`SealedRows::reseal`] did with one batch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResealBatch<C> {
    /// Rows that the active key seals now.
    pub resealed: u64,
    /// Rows that their key did not open. They stay as they are and keep that key alive.
    pub unopenable: u64,
    /// Where the next batch starts, or `None` when no row is left behind this batch.
    pub next: Option<C>,
}

impl<C> ResealBatch<C> {
    /// A batch of `rows`, which are all that a query with `limit` returned, before any is sealed.
    /// `cursor` names the position of a row.
    #[must_use]
    pub fn after_rows<R>(rows: &[R], limit: u32, cursor: impl FnOnce(&R) -> C) -> Self {
        let full = u32::try_from(rows.len()).is_ok_and(|rows| rows >= limit);
        Self {
            resealed: 0,
            unopenable: 0,
            next: rows.last().filter(|_| full).map(cursor),
        }
    }
}

/// The rows that one ring seals.
///
/// `S` is the step of the store, so both methods run in the transaction that holds the ring's
/// lock. A PostgreSQL adapter reaches it through
/// [`PostgresKeyRingStep::connection`](super::PostgresKeyRingStep::connection).
///
/// Each call may take 2 minutes. Then the rotation drops it, its step rolls back, and the pass ends
/// with an error. The next pass starts at the first batch again, so a call that is always slower
/// never gets further.
///
/// Each table needs a foreign key on `(ring, key_version)` to `baukit_data_keys` with
/// `ON DELETE RESTRICT`, and an index that starts with those columns.
pub trait SealedRows<S>: Send + Sync {
    /// A position in the rows, for example the last primary key of a batch.
    type Cursor: Send + Sync;

    /// Whether [`SealedRows::reseal`] can move rows to another key. `false` is for rows that only
    /// name a key, such as keyed hashes. Their old keys wait for the last row to go away, and that
    /// wait is no delay of the rotation.
    const RESEALS: bool = true;

    /// Counts the rows of each key version. Versions without rows may be missing.
    fn count_by_version(
        &self,
        step: &mut S,
    ) -> impl Future<Output = Result<BTreeMap<i32, u64>, ManagedKeyError>> + Send;

    /// Takes up to `limit` rows below [`RingKeys::active_version`] that come after `after`, and
    /// seals each with the active key.
    ///
    /// Select them with `FOR UPDATE SKIP LOCKED` in the order of the cursor. A read without the
    /// row lock could overwrite a newer secret. Count a row that does not open as
    /// [`ResealBatch::unopenable`] and go on, because an error would stop every later row.
    ///
    /// With [`SealedRows::RESEALS`] set to `false`, return an empty batch.
    fn reseal(
        &self,
        step: &mut S,
        keys: &RingKeys,
        after: Option<&Self::Cursor>,
        limit: u32,
    ) -> impl Future<Output = Result<ResealBatch<Self::Cursor>, ManagedKeyError>> + Send;
}
