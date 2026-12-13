//! Finds environment variables and secret files that no field of the configuration reads.

use std::{collections::BTreeMap, fmt};

use serde_ignored::Path;
use thiserror::Error;

/// The variable exists only as `<PREFIX>_ENVIRONMENT`, because the process reads it before it
/// builds a [`ConfigLoader`](crate::ConfigLoader).
const BOOTSTRAP_KEY: &str = "environment";
const SEPARATOR: &str = "__";

/// Names of the environment variables and secret files under the product's prefix that the
/// configuration does not read.
///
/// The process starts with them, so a variable that a release no longer needs does not take it
/// down. `baukit_runtime::ServiceInfo::log_startup` warns about them, and [`UnknownKeys::reject`]
/// turns them into an error for a check before the deployment. It holds names, never values.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UnknownKeys(Vec<String>);

impl UnknownKeys {
    /// The names in upper case and alphabetical order, such as `MYAPP__HTTP__PROT`.
    pub fn names(&self) -> &[String] {
        &self.0
    }

    /// Returns whether the configuration reads every key.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns an error that names the keys, if there are any.
    ///
    /// # Errors
    ///
    /// Returns [`UnknownKeysError`] unless [`UnknownKeys::is_empty`].
    pub fn reject(&self) -> Result<(), UnknownKeysError> {
        if self.is_empty() {
            Ok(())
        } else {
            Err(UnknownKeysError(self.clone()))
        }
    }
}

impl fmt::Display for UnknownKeys {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0.join(", "))
    }
}

/// The environment or the secrets directory holds keys that the configuration does not read.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[error("the configuration reads no such key: {0}")]
pub struct UnknownKeysError(UnknownKeys);

/// The dotted path of a field the deserializer skipped.
pub(crate) fn dotted(path: &Path<'_>) -> String {
    let (parent, key) = match path {
        Path::Root => return String::new(),
        Path::Map { parent, key } => (parent, key.clone()),
        Path::Seq { parent, index } => (parent, index.to_string()),
        Path::Some { parent }
        | Path::NewtypeStruct { parent }
        | Path::NewtypeVariant { parent } => return dotted(parent),
    };
    let parent = dotted(parent);
    if parent.is_empty() {
        key
    } else {
        format!("{parent}.{key}")
    }
}

/// Returns the variables and files that set nothing.
///
/// `skipped` holds the paths the deserializer skipped, `keys` the names of the variables and
/// files, and `read_elsewhere` the paths other code reads, with the reason.
pub(crate) fn unknown<'a>(
    prefix: &str,
    keys: impl Iterator<Item = &'a str>,
    skipped: &[String],
    read_elsewhere: &BTreeMap<String, String>,
) -> UnknownKeys {
    let skipped: Vec<String> = skipped.iter().map(|path| path.to_lowercase()).collect();
    let mut names: Vec<String> = keys
        .filter(|key| {
            *key == BOOTSTRAP_KEY || skipped.iter().any(|skipped| is_within(key, skipped))
        })
        .filter(|key| {
            !read_elsewhere
                .iter()
                .any(|(path, reason)| !reason.trim().is_empty() && is_within(key, path))
        })
        .map(|key| {
            let key = key.replace('.', SEPARATOR).to_uppercase();
            format!("{prefix}{SEPARATOR}{key}")
        })
        .collect();
    names.sort();
    names.dedup();
    UnknownKeys(names)
}

/// The dotted lower-case path that the variable or file `name` sets.
pub(crate) fn key_of(prefix: &str, name: &str) -> Option<String> {
    name.to_lowercase()
        .strip_prefix(&format!("{prefix}{SEPARATOR}").to_lowercase())
        .map(|key| key.replace(SEPARATOR, "."))
}

fn is_within(key: &str, path: &str) -> bool {
    key.strip_prefix(path)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}
