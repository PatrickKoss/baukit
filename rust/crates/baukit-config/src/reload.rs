use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::ErrorKind,
    mem,
    sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard},
};

use serde::de::DeserializeOwned;
use thiserror::Error;

use crate::{
    BaukitConfig, LoadError, Validate, ValidationError,
    layers::Layers,
    live_secret::{LiveSecret, SecretVersion, Slot, is_blank, read_lock},
    secret_files::{ReadError, SecretsDirectory},
};

/// Polls the files behind the [`LiveSecret`] fields of one loaded configuration.
///
/// The crate starts no thread. The process calls [`SecretReloader::poll`] on a schedule.
/// Clones share their state.
#[derive(Clone)]
pub struct SecretReloader {
    source: Arc<SecretSource>,
}

impl SecretReloader {
    /// Names of the files that reload. With none, polling has no effect.
    pub fn secret_names(&self) -> Vec<String> {
        self.source.poller().slots.keys().cloned().collect()
    }

    /// Reads the live files once and publishes all changed values in one step.
    ///
    /// The new values have to pass the checks that startup makes. If a file is missing,
    /// unreadable or empty, or the configuration does not validate, every secret keeps its
    /// value and each poll returns [`PollOutcome::Rejected`] until the files are good again.
    ///
    /// All values come from one version when the directory is a Kubernetes volume. In a
    /// directory of plain files each value is read on its own, so a poll during an update of
    /// several files can publish a mix, and one during a write can publish half a file.
    ///
    /// The call does blocking file I/O.
    pub fn poll(&self) -> PollOutcome {
        let mut poller = self.source.poller();
        let outcome = poller.poll(&self.source.publishing);
        if matches!(outcome, PollOutcome::Rejected(_)) || poller.unreported.is_empty() {
            return outcome;
        }
        PollOutcome::Changed(mem::take(&mut poller.unreported).into_iter().collect())
    }
}

impl fmt::Debug for SecretReloader {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SecretReloader")
            .field("secret_names", &self.secret_names())
            .finish()
    }
}

/// Result of one poll. It names files and fields, never a value.
#[derive(Clone, Debug, Eq, PartialEq)]
#[must_use]
pub enum PollOutcome {
    /// Every live file has the value the process already uses.
    Unchanged,
    /// The process now uses new values from these files.
    Changed(Vec<String>),
    /// The files hold values the process cannot use. It keeps the old ones.
    Rejected(RejectReason),
}

/// Why a poll kept the old values.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
#[non_exhaustive]
pub enum RejectReason {
    /// The secrets directory could not be read.
    #[error("could not read the secrets directory: {0}")]
    Directory(ErrorKind),
    /// A live file is missing, unreadable or not UTF-8.
    #[error("could not read secret file {name}: {kind}")]
    File {
        /// File name.
        name: String,
        /// Kind of the I/O error. `NotFound` means that the file was deleted.
        kind: ErrorKind,
    },
    /// A live file is empty or blank.
    #[error("secret file {name} is empty")]
    Empty {
        /// File name.
        name: String,
    },
    /// The configuration does not deserialize with the new values.
    #[error("the configuration does not load with the new secrets")]
    Configuration,
    /// The configuration does not validate with the new values.
    ///
    /// The messages of the product's checks are left out, because they can quote a value.
    #[error("the configuration does not validate with the new secrets: {}", paths.join(", "))]
    Validation {
        /// Paths of the invalid fields.
        paths: Vec<String>,
    },
}

impl From<ReadError> for RejectReason {
    fn from(failed: ReadError) -> Self {
        let kind = failed.error.kind();
        match failed.name {
            Some(name) => Self::File { name, kind },
            None => Self::Directory(kind),
        }
    }
}

impl From<LoadError> for RejectReason {
    fn from(error: LoadError) -> Self {
        match error {
            LoadError::Validation(errors) => Self::Validation {
                paths: errors
                    .errors()
                    .iter()
                    .map(|error| ValidationError::path(error).to_owned())
                    .collect(),
            },
            _ => Self::Configuration,
        }
    }
}

/// What the live secrets of one configuration share.
pub(crate) struct SecretSource {
    /// Held for writing while a poll replaces several slots, so readers see all or none.
    publishing: RwLock<()>,
    poller: Mutex<Poller>,
}

impl SecretSource {
    pub(crate) fn published(&self) -> RwLockReadGuard<'_, ()> {
        read_lock(&self.publishing)
    }

    pub(crate) fn reread(&self) -> PollOutcome {
        self.poller().poll(&self.publishing)
    }

    fn poller(&self) -> MutexGuard<'_, Poller> {
        self.poller.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl fmt::Debug for SecretSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SecretSource")
            .finish_non_exhaustive()
    }
}

type Check = fn(&Layers, BTreeMap<String, LiveSecret>) -> Result<(), LoadError>;

struct Poller {
    directory: SecretsDirectory,
    layers: Layers,
    check: Check,
    slots: BTreeMap<String, Slot>,
    generation: u64,
    unreported: BTreeSet<String>,
}

impl Poller {
    fn poll(&mut self, publishing: &RwLock<()>) -> PollOutcome {
        match self.try_poll(publishing) {
            Ok(changed) if changed.is_empty() => PollOutcome::Unchanged,
            Ok(changed) => {
                self.unreported.extend(changed.iter().cloned());
                PollOutcome::Changed(changed)
            }
            Err(reason) => PollOutcome::Rejected(reason),
        }
    }

    fn try_poll(&mut self, publishing: &RwLock<()>) -> Result<Vec<String>, RejectReason> {
        if self.slots.is_empty() {
            return Ok(Vec::new());
        }
        let files = self.directory.read_named(&self.slots)?;
        if let Some((name, _)) = files.iter().find(|(_, value)| is_blank(value.expose())) {
            return Err(RejectReason::Empty { name: name.clone() });
        }
        let changed: Vec<_> = self
            .slots
            .iter()
            .filter_map(|(name, slot)| {
                let value = files.get(name)?;
                (slot.version().expose() != value.expose()).then(|| (name, slot, value.clone()))
            })
            .collect();
        if changed.is_empty() {
            return Ok(Vec::new());
        }
        let candidate = files
            .into_iter()
            .map(|(name, value)| (name, LiveSecret::fixed(value)))
            .collect();
        (self.check)(&self.layers, candidate)?;

        self.generation = self.generation.saturating_add(1);
        let _publishing = publishing.write().unwrap_or_else(PoisonError::into_inner);
        Ok(changed
            .into_iter()
            .map(|(name, slot, value)| {
                slot.publish(SecretVersion::new(value, self.generation));
                name.clone()
            })
            .collect())
    }
}

/// Binds the live files to their fields and returns the startup configuration.
pub(crate) fn start<T>(
    directory: SecretsDirectory,
    mut layers: Layers,
) -> Result<(BaukitConfig<T>, SecretReloader), LoadError>
where
    T: Default + Validate + DeserializeOwned,
{
    let slots: BTreeMap<_, _> = layers
        .live_files::<T>()
        .into_iter()
        .filter_map(|name| {
            let value = layers.take_file(&name)?;
            Some((name, Slot::new(value)))
        })
        .collect();
    let source = Arc::new(SecretSource {
        publishing: RwLock::new(()),
        poller: Mutex::new(Poller {
            directory,
            layers,
            check: |layers, live| layers.assemble::<T>(live).map(drop),
            slots: slots.clone(),
            generation: 0,
            unreported: BTreeSet::new(),
        }),
    });
    let live = slots
        .into_iter()
        .map(|(name, slot)| (name, LiveSecret::from_source(slot, Arc::clone(&source))))
        .collect();
    let config = source.poller().layers.assemble(live)?;
    Ok((config, SecretReloader { source }))
}
