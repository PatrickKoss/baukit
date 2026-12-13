use std::path::Path;

use anyhow::Result;

use super::document::{EncryptionRules, Plaintext};
use crate::security_txt::CivilDate;

/// Opens and seals a SOPS file in memory.
pub(super) trait Encryption {
    fn decrypt(&self, ciphertext: &str) -> Result<Plaintext>;
    fn encrypt(&self, plaintext: &Plaintext, rules: &EncryptionRules) -> Result<String>;
}

/// The branch whose files are deployed.
pub(super) trait History {
    /// The name of the branch, such as `origin/main`.
    fn base(&self) -> &str;
    /// The contents of `file` on the branch, if it is there.
    fn base_version(&self, file: &Path) -> Result<Option<String>>;
    /// When `text`, which `file` holds on the branch, arrived there.
    fn on_base_since(&self, file: &Path, text: &str) -> Result<Option<CivilDate>>;
}
