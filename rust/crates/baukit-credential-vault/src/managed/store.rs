use std::future::{Future, ready};

use baukit_core::clock::Timestamp;

use super::{ManagedKeyError, RingName};

/// The state of a data key that exists.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum KeyState {
    /// The key waits for its activation. Instances already load it.
    Prepared,
    /// The key seals new rows.
    Active,
    /// Another key replaced this one. It still opens old rows.
    Retiring,
}

impl KeyState {
    /// The state as the key table stores it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Active => "active",
            Self::Retiring => "retiring",
        }
    }
}

/// One row of the key table.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredKey {
    /// Version of the key within its ring, from 1.
    pub version: i32,
    /// State of the key.
    pub state: KeyState,
    /// Nonce and ciphertext of the key, sealed by the root key.
    pub wrapped: Vec<u8>,
    /// When the key entered its state.
    pub state_changed_at: Timestamp,
}

/// A ring as one step sees it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RingState {
    /// Someone asked for a rotation that no new key has answered yet.
    pub rotation_requested: bool,
    /// Since when the current root key wraps the keys: the creation of the ring or the last
    /// [`KeyRingStep::rewrap`].
    pub root_key_since: Timestamp,
    /// The keys in the order of their versions.
    pub keys: Vec<StoredKey>,
    /// The time of this step.
    pub now: Timestamp,
}

/// The clock that the steps of a pass compare ages with.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PassTime {
    /// Each step reads the clock of the store once it holds the ring's lock. Production uses this,
    /// so that the clocks of the instances do not matter.
    StoreClock,
    /// Every step uses this time. For tests and simulations.
    At(Timestamp),
}

/// What [`KeyRingStep::delete_key`] did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeleteOutcome {
    /// The key is gone once the step commits.
    Deleted,
    /// A row still uses the key. Drop the step.
    InUse,
}

/// What a request for a rotation did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RotationRequest {
    /// The next passes make a new key and activate it.
    Accepted,
    /// A rotation is requested, or a new key waits for its activation. The request changed
    /// nothing. A key that only waits for its deletion does not refuse a request.
    AlreadyRunning,
}

/// The key table.
pub trait KeyRingStore: Send + Sync {
    /// A transaction that holds the lock on one ring.
    type Step: KeyRingStep;

    /// Reads every key of `ring` in one statement, in the order of their versions.
    fn load(
        &self,
        ring: &RingName,
    ) -> impl Future<Output = Result<Vec<StoredKey>, ManagedKeyError>> + Send;

    /// Sets the ring's flag for a rotation, unless one is requested or prepared already. `None`
    /// means that the ring does not exist.
    fn request_rotation(
        &self,
        ring: &RingName,
    ) -> impl Future<Output = Result<Option<RotationRequest>, ManagedKeyError>> + Send;

    /// Starts a transaction and locks `ring`, which it creates first if necessary.
    fn begin(
        &self,
        ring: &RingName,
        time: PassTime,
    ) -> impl Future<Output = Result<Self::Step, ManagedKeyError>> + Send;
}

/// One transaction that holds the lock on one ring. Dropping it rolls it back.
pub trait KeyRingStep: Send {
    /// Reads the ring. Every step that committed before this one is visible.
    fn ring(&mut self) -> impl Future<Output = Result<RingState, ManagedKeyError>> + Send;

    /// Inserts a key. A [`KeyState::Prepared`] key answers the request for a rotation, so this
    /// also clears the ring's flag.
    fn insert_key(
        &mut self,
        key: &StoredKey,
    ) -> impl Future<Output = Result<(), ManagedKeyError>> + Send;

    /// Moves the active key to [`KeyState::Retiring`] and then `version` to [`KeyState::Active`].
    fn activate(
        &mut self,
        version: i32,
        at: Timestamp,
    ) -> impl Future<Output = Result<(), ManagedKeyError>> + Send;

    /// Replaces the wrapped form of a key, which another root key now wraps, and sets the ring's
    /// [`RingState::root_key_since`] to `at`. The key itself and its state stay.
    fn rewrap(
        &mut self,
        version: i32,
        wrapped: &[u8],
        at: Timestamp,
    ) -> impl Future<Output = Result<(), ManagedKeyError>> + Send;

    /// Deletes a retiring key unless a row uses it.
    fn delete_key(
        &mut self,
        version: i32,
    ) -> impl Future<Output = Result<DeleteOutcome, ManagedKeyError>> + Send;

    /// Fails when the step can no longer commit what was written in it. [`KeyRotation`] calls it
    /// after a product call that received the step, before the next change in the step. `hook` names
    /// that call for a log. [`Self::commit`] covers the last call itself.
    ///
    /// The default accepts every step. A store whose transaction can end early or hide a failed
    /// statement overrides it.
    ///
    /// [`KeyRotation`]: super::KeyRotation
    fn require_open(
        &mut self,
        _hook: &'static str,
    ) -> impl Future<Output = Result<(), ManagedKeyError>> + Send {
        ready(Ok(()))
    }

    /// Commits the step and releases the ring. It fails when the store has lost the changes of the
    /// step, for example because a [`KeyChangeLog`](super::KeyChangeLog) hid a database error.
    fn commit(self) -> impl Future<Output = Result<(), ManagedKeyError>> + Send;
}
