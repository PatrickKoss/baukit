use std::future::Future;

use uuid::Uuid;

use crate::{CredentialSecrets, CredentialVault, CredentialVaultError};

/// Which write of a scope a caller has read.
///
/// Every store and every replace gives the scope a new version. The rotation of a data key does so
/// too, because it seals the row again, so a new version does not always mean new secrets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CredentialVersion(Option<Uuid>);

impl CredentialVersion {
    /// The version of a row, from its record id. A row that an adapter wrote before it had record
    /// ids has `None`, and its first replace gives it one.
    #[must_use]
    pub const fn from_stored(record_id: Option<Uuid>) -> Self {
        Self(record_id)
    }

    /// The record id to compare in SQL, with `IS NOT DISTINCT FROM` where the column can be null.
    #[must_use]
    pub const fn stored(self) -> Option<Uuid> {
        self.0
    }
}

/// The secrets of a scope and the version that [`VersionedCredentialVault::replace_version`] needs.
///
/// It has no `Debug`, like the secrets.
#[derive(Clone)]
pub struct StoredCredentials {
    /// The version of `secrets`.
    pub version: CredentialVersion,
    /// The opened secrets.
    pub secrets: CredentialSecrets,
}

/// What [`VersionedCredentialVault::replace_version`] did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use = "a stale replace stored nothing"]
pub enum Replacement {
    /// The secrets are stored and have this version now.
    Replaced(CredentialVersion),
    /// The scope has another version or is gone. Nothing changed.
    Stale,
}

/// A [`CredentialVault`] that replaces secrets only while they are the ones the caller read.
///
/// A token renewal takes seconds. With [`CredentialVault::store`] it can overwrite the tokens of a
/// newer renewal, and it brings back a connection that its owner removed in between.
///
/// An adapter on its own table keeps its rows as they are: a nullable `uuid` column holds the
/// version, and `NULL` is the version of the rows from before. Every statement that writes secrets
/// sets a new random value. `check_versioned_vault_conformance` (feature `test-support`) checks an
/// adapter.
pub trait VersionedCredentialVault: CredentialVault {
    /// Loads the secrets of one scope of `owner_id` with their version.
    ///
    /// Returns [`CredentialVaultError::NotFound`] as [`CredentialVault::load`] does.
    fn load_version(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> impl Future<Output = Result<StoredCredentials, CredentialVaultError>> + Send;

    /// Replaces the secrets of the scope in one statement, if it still has `version`.
    ///
    /// It never creates a row, so a scope that was deleted or whose owner was erased stays gone.
    /// Both are [`Replacement::Stale`], and so is a scope of another owner.
    ///
    /// After an error the replace may have happened. Repeat it with the same `version`. When the
    /// answer is [`Replacement::Stale`], load the scope and compare it with `secrets`.
    fn replace_version(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        version: CredentialVersion,
        secrets: &CredentialSecrets,
    ) -> impl Future<Output = Result<Replacement, CredentialVaultError>> + Send;
}
