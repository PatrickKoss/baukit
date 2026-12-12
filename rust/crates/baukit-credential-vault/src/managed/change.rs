use std::future::Future;

use baukit_core::clock::Timestamp;

use super::{ManagedKeyError, RingName};

/// What happened to a data key.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum KeyChangeKind {
    /// The ring was empty, and its first key is active.
    Created,
    /// A new key exists and waits for its activation.
    Prepared,
    /// The key seals new rows from now on.
    Activated,
    /// Another key replaced this one.
    Retired,
    /// The current root key wraps the key now.
    Rewrapped,
    /// The key is gone.
    Deleted,
}

impl KeyChangeKind {
    pub(crate) const ALL: [Self; 6] = [
        Self::Created,
        Self::Prepared,
        Self::Activated,
        Self::Retired,
        Self::Rewrapped,
        Self::Deleted,
    ];

    /// The change as a word, for logs, metrics and audit entries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Prepared => "prepared",
            Self::Activated => "activated",
            Self::Retired => "retired",
            Self::Rewrapped => "rewrapped",
            Self::Deleted => "deleted",
        }
    }
}

/// One change of one data key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyChange {
    /// The ring of the key.
    pub ring: RingName,
    /// The version of the key.
    pub version: i32,
    /// What happened.
    pub kind: KeyChangeKind,
    /// When, by the clock the pass ran with.
    pub at: Timestamp,
}

/// Records each [`KeyChange`], for example in the audit log.
///
/// `S` is the step of the store. An adapter for PostgreSQL writes its entry through
/// [`PostgresKeyRingStep::connection`](super::PostgresKeyRingStep::connection), so the entry
/// commits together with the change or not at all.
pub trait KeyChangeLog<S>: Send + Sync {
    /// Records `change`, which `step` has made and not yet committed. An error rolls it back.
    fn record(
        &self,
        step: &mut S,
        change: &KeyChange,
    ) -> impl Future<Output = Result<(), ManagedKeyError>> + Send;
}
