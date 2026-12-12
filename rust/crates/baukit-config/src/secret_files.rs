use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

use config::ConfigError;

use crate::Secret;

const DIRECTORY_SUFFIX: &str = "_SECRETS_DIR";

/// Symlink to the current version of a mounted volume. Kubelet replaces it atomically, see
/// <https://github.com/kubernetes/kubernetes/blob/v1.34.0/pkg/volume/util/atomic_writer.go>.
const VERSION_LINK: &str = "..data";

const MAX_VERSIONS_PER_READ: usize = 3;

pub(crate) type SecretFiles = BTreeMap<String, Secret<String>>;

/// The directory of mounted secret files, if one is configured.
pub(crate) struct SecretsDirectory {
    path: Option<PathBuf>,
    setting: String,
}

/// Why a file or the directory could not be read. `name` is `None` for the directory.
#[derive(Debug)]
pub(crate) struct ReadError {
    pub(crate) name: Option<String>,
    path: PathBuf,
    pub(crate) error: io::Error,
}

impl SecretsDirectory {
    pub(crate) fn at(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            setting: "secrets directory".to_owned(),
        }
    }

    /// Uses the directory that `<PREFIX>_SECRETS_DIR` names. Unset or empty means no files.
    pub(crate) fn from_environment(prefix: &str) -> Self {
        let setting = format!("{prefix}{DIRECTORY_SUFFIX}");
        Self {
            path: env::var_os(&setting)
                .filter(|directory| !directory.is_empty())
                .map(PathBuf::from),
            setting,
        }
    }

    /// Reads every file whose name starts with the prefix, keyed by file name.
    pub(crate) fn read_all(&self, prefix: &str) -> Result<SecretFiles, ConfigError> {
        let key_prefix = format!("{prefix}__").to_ascii_lowercase();
        self.read_one_version(|directory, version| {
            let mut files = SecretFiles::new();
            for name in file_names(directory)? {
                if name.to_ascii_lowercase().starts_with(&key_prefix) {
                    let value = read_file(directory, version, &name)?;
                    files.insert(name, value);
                }
            }
            Ok(files)
        })
        .map_err(|failed| {
            ConfigError::Message(format!(
                "{}: could not read {}: {}",
                self.setting,
                failed.path.display(),
                failed.error
            ))
        })
    }

    /// Reads the files that the keys of `names` name. All of them must exist.
    pub(crate) fn read_named<V>(
        &self,
        names: &BTreeMap<String, V>,
    ) -> Result<SecretFiles, ReadError> {
        self.read_one_version(|directory, version| {
            names
                .keys()
                .map(|name| Ok((name.clone(), read_file(directory, version, name)?)))
                .collect()
        })
    }

    /// Resolves the version link once and passes it to `read`, so all files come from one version.
    ///
    /// Kubelet deletes the old version after it swaps the link. A read that fails while the
    /// link moved on starts over with the new version.
    fn read_one_version(
        &self,
        read: impl Fn(&Path, Option<&Path>) -> Result<SecretFiles, ReadError>,
    ) -> Result<SecretFiles, ReadError> {
        let Some(directory) = &self.path else {
            return Ok(SecretFiles::new());
        };
        let mut version = current_version(directory)?;
        for _ in 1..MAX_VERSIONS_PER_READ {
            let result = read(directory, version.as_deref());
            if result.is_ok() {
                return result;
            }
            let newer = current_version(directory)?;
            if newer == version {
                return result;
            }
            version = newer;
        }
        read(directory, version.as_deref())
    }
}

/// Returns the directory the version link points to, or `None` when there is no such link.
fn current_version(directory: &Path) -> Result<Option<PathBuf>, ReadError> {
    let link = directory.join(VERSION_LINK);
    match fs::read_link(&link) {
        Ok(target) => Ok(Some(directory.join(target))),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(directory_error(&link, error)),
    }
}

fn file_names(directory: &Path) -> Result<Vec<String>, ReadError> {
    let mut names = Vec::new();
    for entry in fs::read_dir(directory).map_err(|error| directory_error(directory, error))? {
        let entry = entry.map_err(|error| directory_error(directory, error))?;
        if let Ok(name) = entry.file_name().into_string() {
            names.push(name);
        }
    }
    Ok(names)
}

fn read_file(
    directory: &Path,
    version: Option<&Path>,
    name: &str,
) -> Result<Secret<String>, ReadError> {
    let entry = directory.join(name);
    let path = version
        .and_then(|version| {
            let target = fs::read_link(&entry).ok()?;
            Some(version.join(target.strip_prefix(VERSION_LINK).ok()?))
        })
        .unwrap_or(entry);
    match fs::read_to_string(&path) {
        Ok(value) => Ok(Secret::new(value)),
        Err(error) => Err(ReadError {
            name: Some(name.to_owned()),
            path,
            error,
        }),
    }
}

fn directory_error(path: &Path, error: io::Error) -> ReadError {
    ReadError {
        name: None,
        path: path.to_owned(),
        error,
    }
}
