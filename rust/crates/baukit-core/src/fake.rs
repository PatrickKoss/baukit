//! Helpers for in-memory fakes that must behave like a PostgreSQL adapter.
//!
//! Differential tests of fakes against PostgreSQL kept finding the same two differences: the
//! fake overwrote a row whose id was taken where the primary key refused it, and the fake kept
//! nanoseconds that a `timestamptz` column drops. [`FirstSeen`] and [`postgres_timestamp`] make
//! a fake match on both.

use std::{borrow::Borrow, collections::HashMap, hash::Hash, ops::Deref};

use jiff::{Timestamp, TimestampRound, Unit};
use thiserror::Error;

/// The id was already taken, so the row was not stored.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("id is already taken")]
pub struct IdTaken;

/// A map that refuses a taken key instead of overwriting it, like a primary key.
///
/// Reads go through [`Deref`] to the inner [`HashMap`]. Writes go only through
/// [`FirstSeen::insert`], [`FirstSeen::remove`] and [`FirstSeen::retain`].
#[derive(Clone, Debug)]
pub struct FirstSeen<K, V>(HashMap<K, V>);

impl<K, V> Default for FirstSeen<K, V> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<K: Eq + Hash, V> FirstSeen<K, V> {
    /// Stores `value` under `key` if the key is free.
    ///
    /// # Errors
    ///
    /// [`IdTaken`] when `key` holds a value; that value stays.
    pub fn insert(&mut self, key: K, value: V) -> Result<(), IdTaken> {
        if self.0.contains_key(&key) {
            return Err(IdTaken);
        }
        self.0.insert(key, value);
        Ok(())
    }

    /// Removes the value of `key` and returns it.
    pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.0.remove(key)
    }

    /// Keeps only the entries for which `keep` returns true.
    pub fn retain(&mut self, keep: impl FnMut(&K, &mut V) -> bool) {
        self.0.retain(keep);
    }
}

impl<K, V> Deref for FirstSeen<K, V> {
    type Target = HashMap<K, V>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// `at` as a PostgreSQL `timestamptz` column returns it: cut to whole microseconds.
///
/// jiff-sqlx drops the sub-microsecond part when it encodes a timestamp, so a fake that stores
/// this value compares and returns what the adapter does.
#[must_use]
pub fn postgres_timestamp(at: Timestamp) -> Timestamp {
    let cut = TimestampRound::new()
        .smallest(Unit::Microsecond)
        .mode(jiff::RoundMode::Trunc);
    at.round(cut).unwrap_or(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_id_keeps_its_first_value() {
        let mut rows = FirstSeen::default();
        assert_eq!(rows.insert("a", 1), Ok(()));
        assert_eq!(rows.insert("a", 2), Err(IdTaken));
        assert_eq!(rows.get("a"), Some(&1));
        assert_eq!(rows.remove("a"), Some(1));
        assert_eq!(rows.insert("a", 3), Ok(()));
    }

    #[test]
    fn timestamps_lose_their_nanoseconds_like_postgres() {
        let at = Timestamp::new(1_700_000_000, 123_456_789).unwrap_or(Timestamp::UNIX_EPOCH);
        let stored = postgres_timestamp(at);
        assert_eq!(stored.subsec_nanosecond(), 123_456_000);
        assert_eq!(stored.as_second(), 1_700_000_000);
        assert_eq!(postgres_timestamp(stored), stored);
    }
}
