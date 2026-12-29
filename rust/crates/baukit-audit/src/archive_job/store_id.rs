use std::fmt;

use crate::ArchiveError;

const MAX_ID_LEN: usize = 32;

/// The name a product gives to one store of the archive, such as `primary`.
///
/// Every segment keeps the ids of the stores that hold its copies. So an id belongs to the objects and not to a
/// place in the settings: it stays when the stores change places or when the bucket moves with its objects, and a
/// new empty bucket gets a new one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StoreId(String);

impl StoreId {
    /// # Errors
    ///
    /// [`ArchiveError::InvalidInput`] unless `value` has 1 to 32 characters of `a-z 0-9 -`.
    pub fn new(value: &str) -> Result<Self, ArchiveError> {
        let allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
        if value.is_empty() || value.len() > MAX_ID_LEN || !value.bytes().all(allowed) {
            return Err(ArchiveError::InvalidInput(
                "archive store id must be 1 to 32 characters of a-z 0-9 -",
            ));
        }
        Ok(Self(value.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for StoreId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_a_short_lowercase_name() {
        assert_eq!(StoreId::new("eu-2").expect("id").as_str(), "eu-2");
        for refused in ["", "Primary", "a b", "a/b", &"a".repeat(33)] {
            assert!(StoreId::new(refused).is_err(), "{refused}");
        }
    }
}
