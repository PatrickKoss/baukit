//! Purges: batched deletes of rows a product no longer needs.
//!
//! A crate that ships a table exports its purges as a [`Purges`] list, so a product that merges
//! the list gets every purge the crate adds later. `baukit_ops::maintenance` runs the list.
//!
//! ```
//! use baukit_core::maintenance::{PURGE_BATCH, PurgeBatch, Purges};
//!
//! let purges = Purges::new().with("expired_invites", |_now| async {
//!     let deleted = 0;
//!     Ok::<_, std::io::Error>(PurgeBatch::of(deleted, PURGE_BATCH))
//! });
//! assert_eq!(purges.tables().collect::<Vec<_>>(), ["expired_invites"]);
//! ```

use std::{error::Error, fmt, future::Future, num::NonZeroU32, pin::Pin};

use jiff::{SignedDuration, Timestamp};

/// Rows or row groups one purge batch may delete.
pub const PURGE_BATCH: NonZeroU32 = match NonZeroU32::new(1000) {
    Some(batch) => batch,
    None => NonZeroU32::MIN,
};

/// Why a purge batch failed.
pub type PurgeError = Box<dyn Error + Send + Sync>;

/// What one purge batch did.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PurgeBatch {
    /// Rows the batch deleted.
    pub deleted: u64,
    /// Whether another batch may find more rows.
    pub more: bool,
    /// Problems the batch found in the table and cannot repair, such as a broken audit chain.
    pub findings: u64,
}

impl PurgeBatch {
    /// A batch that may have more behind it when it deleted `limit` rows or more.
    #[must_use]
    pub fn of(deleted: u64, limit: NonZeroU32) -> Self {
        Self {
            deleted,
            more: deleted >= u64::from(limit.get()),
            findings: 0,
        }
    }
}

/// The time `retention` before `now`.
#[must_use]
pub fn cutoff(now: Timestamp, retention: SignedDuration) -> Timestamp {
    now.checked_sub(retention).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// One purge of a [`Purges`] list.
pub trait DynPurge: Send + Sync {
    /// The table whose rows the purge deletes.
    fn table(&self) -> &'static str;

    /// Deletes one batch of rows that expired before `now`.
    fn batch(
        &self,
        now: Timestamp,
    ) -> Pin<Box<dyn Future<Output = Result<PurgeBatch, PurgeError>> + Send + '_>>;
}

struct FnPurge<F> {
    table: &'static str,
    batch: F,
}

impl<F, Fut, E> DynPurge for FnPurge<F>
where
    F: Fn(Timestamp) -> Fut + Send + Sync,
    Fut: Future<Output = Result<PurgeBatch, E>> + Send,
    E: Into<PurgeError>,
{
    fn table(&self) -> &'static str {
        self.table
    }

    fn batch(
        &self,
        now: Timestamp,
    ) -> Pin<Box<dyn Future<Output = Result<PurgeBatch, PurgeError>> + Send + '_>> {
        Box::pin(async move { (self.batch)(now).await.map_err(Into::into) })
    }
}

/// An ordered list of purges.
#[derive(Default)]
pub struct Purges(Vec<Box<dyn DynPurge>>);

impl Purges {
    /// An empty list.
    #[must_use]
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// Adds a purge of `table`.
    ///
    /// `batch` deletes one bounded batch per call and must be safe to repeat. Skip locked rows
    /// instead of waiting for them, because several replicas can run the same purge.
    #[must_use]
    pub fn with<F, Fut, E>(mut self, table: &'static str, batch: F) -> Self
    where
        F: Fn(Timestamp) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<PurgeBatch, E>> + Send + 'static,
        E: Into<PurgeError> + 'static,
    {
        self.0.push(Box::new(FnPurge { table, batch }));
        self
    }

    /// Appends the purges of `other`.
    #[must_use]
    pub fn with_all(mut self, other: Self) -> Self {
        self.0.extend(other.0);
        self
    }

    /// Drops the purges of `table`, for a product that keeps its rows or adds a purge of its own.
    #[must_use]
    pub fn without(mut self, table: &str) -> Self {
        self.0.retain(|purge| purge.table() != table);
        self
    }

    /// The purged tables, in order.
    pub fn tables(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.0.iter().map(|purge| purge.table())
    }

    /// The purges, in order.
    #[must_use]
    pub fn as_slice(&self) -> &[Box<dyn DynPurge>] {
        &self.0
    }
}

impl fmt::Debug for Purges {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_list().entries(self.tables()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn purges(tables: &[&'static str]) -> Purges {
        tables.iter().fold(Purges::new(), |purges, table| {
            purges.with(table, |_| async {
                Ok::<_, std::io::Error>(PurgeBatch::default())
            })
        })
    }

    #[test]
    fn a_full_batch_may_have_more_behind_it() {
        assert!(PurgeBatch::of(1000, PURGE_BATCH).more);
        assert!(!PurgeBatch::of(999, PURGE_BATCH).more);
    }

    #[test]
    fn a_product_replaces_one_purge_of_a_merged_list() {
        let list = purges(&["first", "second"])
            .without("first")
            .with_all(purges(&["first"]));
        assert_eq!(list.tables().collect::<Vec<_>>(), ["second", "first"]);
    }

    #[test]
    fn a_cutoff_before_the_supported_range_deletes_nothing_recent() {
        assert_eq!(
            cutoff(Timestamp::MIN, SignedDuration::from_hours(1)),
            Timestamp::UNIX_EPOCH
        );
    }
}
