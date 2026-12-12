use std::{
    cell::RefCell,
    collections::BTreeMap,
    fmt,
    sync::{Arc, PoisonError, RwLock, RwLockReadGuard},
};

use serde::{Deserialize, Deserializer, de::Error as _};
use thiserror::Error;

use crate::{
    REDACTED, Secret,
    reload::{PollOutcome, SecretSource},
};

/// A secret that a running process can replace.
///
/// Use it as a field type in a configuration loaded with
/// [`ConfigLoader::load_reloadable`](crate::ConfigLoader::load_reloadable). The field follows
/// its file in the secrets directory. A value from any other source never changes. Clones
/// share the value, so an adapter keeps a clone and calls [`LiveSecret::current`] on each use.
///
/// Only one field may read the file. A second one, such as a flattened map that collects every
/// key, gets a placeholder instead of the value.
///
/// Deserialization rejects an empty or blank value.
#[derive(Clone)]
pub struct LiveSecret {
    slot: Slot,
    source: Option<Arc<SecretSource>>,
}

impl LiveSecret {
    /// Wraps a value that never changes.
    pub fn fixed(value: Secret<String>) -> Self {
        Self {
            slot: Slot::new(value),
            source: None,
        }
    }

    pub(crate) fn from_source(slot: Slot, source: Arc<SecretSource>) -> Self {
        Self {
            slot,
            source: Some(source),
        }
    }

    /// Returns the value and its generation.
    ///
    /// Separate calls can return values from different reloads. Read secrets that belong
    /// together through a [`LiveSecretGroup`].
    pub fn current(&self) -> SecretVersion {
        let _published = self.source.as_deref().map(SecretSource::published);
        self.slot.version()
    }

    /// Polls the secret files now instead of at the next scheduled poll.
    ///
    /// For a caller whose secret was refused: reread, then retry once if the generation
    /// changed. The call reads every live file and blocks, so async code runs it on a
    /// blocking thread. A fixed secret returns [`PollOutcome::Unchanged`]. The next
    /// [`SecretReloader::poll`](crate::SecretReloader::poll) reports the change as well.
    pub fn reread(&self) -> PollOutcome {
        self.source
            .as_ref()
            .map_or(PollOutcome::Unchanged, |source| source.reread())
    }

    /// Whether another clone of this secret exists.
    pub(crate) fn is_shared(&self) -> bool {
        Arc::strong_count(&self.slot.0) > 1
    }
}

impl fmt::Debug for LiveSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(REDACTED)
    }
}

impl<'de> Deserialize<'de> for LiveSecret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Secret::<String>::deserialize(deserializer)?;
        let handed_out = HANDOUT.with_borrow(|live| live.get(value.expose()).cloned());
        let secret = handed_out.unwrap_or_else(|| Self::fixed(value));
        if is_blank(secret.slot.version().expose()) {
            return Err(D::Error::custom("a secret must not be empty"));
        }
        Ok(secret)
    }
}

pub(crate) fn is_blank(value: &str) -> bool {
    value.trim().is_empty()
}

/// One value of a [`LiveSecret`]. The value is zeroized when the last reader drops it.
#[derive(Clone)]
pub struct SecretVersion {
    value: Arc<Secret<String>>,
    generation: u64,
}

impl SecretVersion {
    pub(crate) fn new(value: Secret<String>, generation: u64) -> Self {
        Self {
            value: Arc::new(value),
            generation,
        }
    }

    /// Deliberately exposes the secret value.
    pub fn expose(&self) -> &str {
        self.value.expose()
    }

    /// Number of the reload that last changed this secret, 0 for the startup value.
    ///
    /// It never decreases, and it changes exactly when the value does. Adapters that hold
    /// connections compare it to learn that they have to reconnect.
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

impl fmt::Debug for SecretVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SecretVersion")
            .field("value", &REDACTED)
            .field("generation", &self.generation)
            .finish()
    }
}

/// Secrets that belong together, such as a username and its password or a certificate and its key.
///
/// [`LiveSecretGroup::current`] returns values that one reload published together. With a
/// Kubernetes volume they come from one version of the volume.
#[derive(Clone, Debug)]
pub struct LiveSecretGroup<const N: usize> {
    secrets: [LiveSecret; N],
    source: Option<Arc<SecretSource>>,
}

impl<const N: usize> LiveSecretGroup<N> {
    /// Groups secrets of one loaded configuration. Fixed secrets fit into any group.
    ///
    /// # Errors
    ///
    /// Returns [`SecretGroupError`] when two secrets come from separate loads, because their
    /// reloads are independent.
    pub fn new(secrets: [LiveSecret; N]) -> Result<Self, SecretGroupError> {
        let mut sources = secrets.iter().filter_map(|secret| secret.source.as_ref());
        let source = sources.next().cloned();
        if let Some(first) = &source
            && sources.any(|other| !Arc::ptr_eq(first, other))
        {
            return Err(SecretGroupError);
        }
        Ok(Self { secrets, source })
    }

    /// Returns all values as one reload published them.
    pub fn current(&self) -> SecretGroupVersion<N> {
        let _published = self.source.as_deref().map(SecretSource::published);
        SecretGroupVersion {
            versions: self.secrets.each_ref().map(|secret| secret.slot.version()),
        }
    }
}

/// The values of a [`LiveSecretGroup`] at one moment, in the order of the group.
#[derive(Clone, Debug)]
pub struct SecretGroupVersion<const N: usize> {
    versions: [SecretVersion; N],
}

impl<const N: usize> SecretGroupVersion<N> {
    /// Deliberately exposes the secret values.
    pub fn expose(&self) -> [&str; N] {
        self.versions.each_ref().map(SecretVersion::expose)
    }

    /// Number of the reload that last changed any secret of the group, 0 for the startup values.
    pub fn generation(&self) -> u64 {
        self.versions
            .iter()
            .map(SecretVersion::generation)
            .max()
            .unwrap_or(0)
    }
}

/// The secrets of a [`LiveSecretGroup`] come from separate configuration loads.
#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
#[error("the secrets of a group must come from one loaded configuration")]
pub struct SecretGroupError;

/// The shared place that holds the current version of one secret.
#[derive(Clone)]
pub(crate) struct Slot(Arc<RwLock<SecretVersion>>);

impl Slot {
    pub(crate) fn new(value: Secret<String>) -> Self {
        Self(Arc::new(RwLock::new(SecretVersion::new(value, 0))))
    }

    pub(crate) fn version(&self) -> SecretVersion {
        read_lock(&self.0).clone()
    }

    pub(crate) fn publish(&self, version: SecretVersion) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = version;
    }
}

pub(crate) fn read_lock<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

thread_local! {
    static HANDOUT: RefCell<BTreeMap<String, LiveSecret>> = const { RefCell::new(BTreeMap::new()) };
}

/// The value that stands for a live secret while the configuration is deserialized.
pub(crate) fn placeholder(name: &str) -> String {
    format!("\u{0}baukit-live-secret\u{0}{name}")
}

/// Runs `deserialize` while each [`LiveSecret`] that meets the placeholder of an entry in
/// `live` becomes a clone of that entry.
pub(crate) fn handout<R>(live: BTreeMap<String, LiveSecret>, deserialize: impl FnOnce() -> R) -> R {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            HANDOUT.take();
        }
    }
    HANDOUT.set(
        live.into_iter()
            .map(|(name, secret)| (placeholder(&name), secret))
            .collect(),
    );
    let _reset = Reset;
    deserialize()
}
