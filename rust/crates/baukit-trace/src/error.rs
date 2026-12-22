use std::fmt;

use thiserror::Error;

/// What is wrong with a key or name. It holds no part of the text, because the text can be
/// personal data and errors end up in logs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextFault {
    Empty,
    /// The first character that is not allowed starts at this byte.
    ForbiddenAt(usize),
    /// Valid, but not the one the trace already has.
    Differs,
}

impl TextFault {
    /// The first fault of a text that must not be empty and may hold only `allowed` characters.
    pub(crate) fn find(text: &str, allowed: impl Fn(usize, char) -> bool) -> Option<Self> {
        if text.is_empty() {
            return Some(Self::Empty);
        }
        text.char_indices()
            .find(|(index, character)| !allowed(*index, *character))
            .map(|(index, _)| Self::ForbiddenAt(index))
    }
}

impl fmt::Display for TextFault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("it is empty"),
            Self::ForbiddenAt(index) => {
                write!(formatter, "the character at byte {index} is not allowed")
            }
            Self::Differs => formatter.write_str("it differs from the first one"),
        }
    }
}

/// Every way an event can fail to become a trace line.
#[derive(Debug, Error)]
pub enum TraceError {
    #[error("invalid key, {0}: keys are printable ASCII without space, quote or backslash")]
    InvalidKey(TextFault),
    #[error("invalid {field}, {fault}")]
    InvalidName {
        field: &'static str,
        fault: TextFault,
    },
    #[error("{field} {value} is out of range")]
    OutOfRange { field: &'static str, value: u64 },
    #[error("trace file {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("trace sink lock poisoned by a panicking writer")]
    Poisoned,
    #[cfg(feature = "postgres")]
    #[error("trace database: {0}")]
    Database(#[from] sqlx::Error),
}
