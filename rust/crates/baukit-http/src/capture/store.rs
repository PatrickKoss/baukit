use std::{
    fs::{self, OpenOptions},
    io::{self, Write as _},
    os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use baukit_core::{capture::Cassette, clock::Timestamp};

/// How long a cassette stays before the purge deletes it.
pub const CASSETTE_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How often the capture layer purges expired cassettes while it writes new ones.
pub const PURGE_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

const DIRECTORY_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;
const GROUP_OTHER_BITS: u32 = 0o077;
const CASSETTE_EXTENSION: &str = "ndjson";
const MAX_REQUEST_ID_LEN: usize = 64;

/// Why the cassette directory cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum CassetteStoreError {
    /// The directory could not be created, read or written.
    #[error("cassette directory {path} is not usable")]
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The I/O error.
        #[source]
        source: io::Error,
    },
    /// The directory is a symlink or other users may read or write it.
    #[error("cassette directory {path} must be a directory only its owner can access (mode 0700)")]
    Permissions {
        /// The directory.
        path: PathBuf,
    },
    /// The request id is empty, too long, or holds characters other than ASCII
    /// letters, digits, `-` and `_`.
    #[error("request id is not usable as a cassette name")]
    InvalidRequestId,
    /// A cassette for this request id exists already; the store never replaces one.
    #[error("cassette {path} exists already")]
    Exists {
        /// The existing cassette.
        path: PathBuf,
    },
    /// A cassette could not be encoded.
    #[error("cassette could not be encoded")]
    Encode(#[source] serde_json::Error),
}

/// Local cassette files: one per request id, mode 0600, in a directory only the owner can access.
#[derive(Clone, Debug)]
pub struct CassetteStore {
    directory: PathBuf,
    last_purge: Arc<Mutex<SystemTime>>,
}

impl CassetteStore {
    /// Opens `directory`, creating it with mode 0700, and purges cassettes expired at `now`.
    ///
    /// # Errors
    ///
    /// Returns [`CassetteStoreError::Permissions`] when the path is a symlink or
    /// grants group or other access after setting it to 0700, and
    /// [`CassetteStoreError::Io`] when it cannot be created or purged.
    pub fn open(directory: &Path, now: Timestamp) -> Result<Self, CassetteStoreError> {
        let io_error = |source| CassetteStoreError::Io {
            path: directory.to_path_buf(),
            source,
        };
        fs::create_dir_all(directory).map_err(io_error)?;
        let metadata = fs::symlink_metadata(directory).map_err(io_error)?;
        if !metadata.is_dir() {
            return Err(CassetteStoreError::Permissions {
                path: directory.to_path_buf(),
            });
        }
        fs::set_permissions(directory, fs::Permissions::from_mode(DIRECTORY_MODE))
            .map_err(io_error)?;
        let mode = fs::symlink_metadata(directory)
            .map_err(io_error)?
            .permissions()
            .mode();
        if mode & GROUP_OTHER_BITS != 0 {
            return Err(CassetteStoreError::Permissions {
                path: directory.to_path_buf(),
            });
        }
        let now = system_time(now);
        let store = Self {
            directory: directory.to_path_buf(),
            last_purge: Arc::new(Mutex::new(now)),
        };
        store.purge_expired_before(now)?;
        Ok(store)
    }

    /// The cassette directory.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The path of the cassette for `request_id`.
    ///
    /// # Errors
    ///
    /// Returns [`CassetteStoreError::InvalidRequestId`] when [`file_stem`] rejects it.
    pub fn path_for(&self, request_id: &str) -> Result<PathBuf, CassetteStoreError> {
        let stem = file_stem(request_id).ok_or(CassetteStoreError::InvalidRequestId)?;
        Ok(self.directory.join(format!("{stem}.{CASSETTE_EXTENSION}")))
    }

    /// Writes `cassette` atomically: a 0600 temporary file, synced, then hard-linked
    /// to its final name, which fails when that name exists.
    ///
    /// Purges expired cassettes first when the last purge is a day older than the
    /// cassette's `recorded_at`.
    ///
    /// # Errors
    ///
    /// Returns [`CassetteStoreError::InvalidRequestId`] for an unusable request id,
    /// [`CassetteStoreError::Exists`] when a cassette for the request id exists,
    /// and [`CassetteStoreError::Encode`] or [`CassetteStoreError::Io`] otherwise.
    pub fn write(&self, cassette: &Cassette) -> Result<PathBuf, CassetteStoreError> {
        let target = self.path_for(&cassette.header.request_id)?;
        self.purge_if_due(system_time(cassette.header.recorded_at))?;
        let text = cassette.to_ndjson().map_err(CassetteStoreError::Encode)?;
        let temporary = self
            .directory
            .join(format!(".{}.tmp", uuid::Uuid::new_v4()));
        let linked = write_new(&temporary, text.as_bytes())
            .and_then(|()| fs::hard_link(&temporary, &target));
        let _already_gone = fs::remove_file(&temporary);
        match linked {
            Ok(()) => Ok(target),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                Err(CassetteStoreError::Exists { path: target })
            }
            Err(source) => Err(CassetteStoreError::Io {
                path: target,
                source,
            }),
        }
    }

    /// Deletes every cassette whose file is older than [`CASSETTE_RETENTION`] at `now`.
    ///
    /// # Errors
    ///
    /// Returns [`CassetteStoreError::Io`] when the directory cannot be read or a file
    /// cannot be deleted.
    pub fn purge_expired_at(&self, now: Timestamp) -> Result<usize, CassetteStoreError> {
        self.purge_expired_before(system_time(now))
    }

    fn purge_expired_before(&self, now: SystemTime) -> Result<usize, CassetteStoreError> {
        let cutoff = now
            .checked_sub(CASSETTE_RETENTION)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        self.delete_where(|path| {
            let modified = fs::metadata(path)?.modified()?;
            Ok(modified < cutoff)
        })
    }

    /// Deletes every cassette whose header records `subject_hash`.
    ///
    /// # Errors
    ///
    /// Returns [`CassetteStoreError::Io`] when the directory or a cassette cannot be
    /// read, or a file cannot be deleted.
    pub fn erase_subject(&self, subject_hash: &str) -> Result<usize, CassetteStoreError> {
        let needle = format!("\"subject_hash\":{}", serde_json::Value::from(subject_hash));
        self.delete_where(|path| {
            let text = fs::read_to_string(path)?;
            Ok(text
                .lines()
                .next()
                .is_some_and(|header| header.contains(&needle)))
        })
    }

    fn purge_if_due(&self, now: SystemTime) -> Result<(), CassetteStoreError> {
        let due = {
            let mut last = match self.last_purge.lock() {
                Ok(last) => last,
                Err(poisoned) => poisoned.into_inner(),
            };
            let due = now
                .duration_since(*last)
                .is_ok_and(|age| age >= PURGE_INTERVAL);
            if due {
                *last = now;
            }
            due
        };
        if due {
            self.purge_expired_before(now)?;
        }
        Ok(())
    }

    fn delete_where(
        &self,
        matches: impl Fn(&Path) -> io::Result<bool>,
    ) -> Result<usize, CassetteStoreError> {
        let io_error = |source| CassetteStoreError::Io {
            path: self.directory.clone(),
            source,
        };
        let mut deleted = 0;
        for entry in fs::read_dir(&self.directory).map_err(io_error)? {
            let path = entry.map_err(io_error)?.path();
            let is_cassette = path
                .extension()
                .is_some_and(|extension| extension == CASSETTE_EXTENSION);
            if is_cassette && matches(&path).map_err(io_error)? {
                fs::remove_file(&path).map_err(io_error)?;
                deleted += 1;
            }
        }
        Ok(deleted)
    }
}

/// A request id usable as a file stem, or `None` when it holds anything but
/// ASCII letters, digits, `-` and `_` or is too long.
#[must_use]
pub fn file_stem(request_id: &str) -> Option<&str> {
    let usable = !request_id.is_empty()
        && request_id.len() <= MAX_REQUEST_ID_LEN
        && request_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    usable.then_some(request_id)
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// `timestamp` at second precision; times before 1970 count as the epoch.
fn system_time(timestamp: Timestamp) -> SystemTime {
    let seconds = u64::try_from(timestamp.as_second()).unwrap_or_default();
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap_or(SystemTime::UNIX_EPOCH)
}
