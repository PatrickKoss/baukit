//! Read cassettes that `baukit_http::capture` recorded, for replay in tests.
//!
//! [`load`] reads one cassette and refuses an unknown format or a cassette
//! redacted with another key, so an old cassette fails clearly instead of
//! replaying wrong.

use std::{io, path::Path};

pub use baukit_core::capture::{
    CASSETTE_FORMAT, CapturedBody, Cassette, CassetteEntry, CassetteError, CassetteHeader,
    Exchange, JobSnapshot,
};
pub use baukit_http::capture::Redactor;

/// Why a cassette could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    /// The file could not be read.
    #[error("cassette {path} could not be read")]
    Read {
        /// The cassette path.
        path: String,
        /// The I/O error.
        #[source]
        source: io::Error,
    },
    /// The file is not a cassette this version can replay with this key.
    #[error("cassette {path} cannot be replayed")]
    Cassette {
        /// The cassette path.
        path: String,
        /// Why.
        #[source]
        source: CassetteError,
    },
}

/// Loads the cassette at `path` for a replay that holds `redactor`'s key.
///
/// # Errors
///
/// Returns [`ReplayError::Read`] when the file cannot be read and
/// [`ReplayError::Cassette`] when its format is unknown, its key id differs
/// from `redactor`'s, or a line is malformed.
pub fn load(path: &Path, redactor: &Redactor) -> Result<Cassette, ReplayError> {
    let text = std::fs::read_to_string(path).map_err(|source| ReplayError::Read {
        path: path.display().to_string(),
        source,
    })?;
    Cassette::from_ndjson(&text, redactor.key_id()).map_err(|source| ReplayError::Cassette {
        path: path.display().to_string(),
        source,
    })
}

#[cfg(test)]
mod tests;
