use std::{env, fs, path::Path};

use config::{ConfigError, Map};

const DIRECTORY_SUFFIX: &str = "_SECRETS_DIR";

/// Reads the mounted secret files of the directory in `<PREFIX>_SECRETS_DIR`, keyed by file name.
pub(crate) fn from_environment(prefix: &str) -> Result<Map<String, String>, ConfigError> {
    let variable = format!("{prefix}{DIRECTORY_SUFFIX}");
    match env::var_os(&variable) {
        Some(directory) if !directory.is_empty() => read(Path::new(&directory), prefix)
            .map_err(|error| ConfigError::Message(format!("{variable}: {error}"))),
        _ => Ok(Map::new()),
    }
}

fn read(directory: &Path, prefix: &str) -> Result<Map<String, String>, String> {
    let failed = |path: &Path, error| format!("could not read {}: {error}", path.display());
    let key_prefix = format!("{prefix}__").to_ascii_lowercase();
    let mut values = Map::new();
    for entry in fs::read_dir(directory).map_err(|error| failed(directory, error))? {
        let path = entry.map_err(|error| failed(directory, error))?.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.to_ascii_lowercase().starts_with(&key_prefix) {
            continue;
        }
        let value = fs::read_to_string(&path).map_err(|error| failed(&path, error))?;
        values.insert(name.to_owned(), value);
    }
    Ok(values)
}
