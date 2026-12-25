use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use uuid::Uuid;

use crate::{
    CredentialSecrets, CredentialVault, CredentialVaultError, CredentialVersion, Replacement,
    StoredCredentials, VersionedCredentialVault,
};

struct Row {
    owner_id: Uuid,
    stored: StoredCredentials,
}

/// A [`VersionedCredentialVault`] in memory, for tests. It encrypts nothing. Clones share the rows.
///
/// As in [`PostgresCredentialVault`](crate::managed::PostgresCredentialVault), the first store of a
/// scope makes its caller the owner.
#[derive(Clone, Default)]
pub struct MemoryCredentialVault(Arc<Mutex<BTreeMap<Uuid, Row>>>);

impl MemoryCredentialVault {
    /// An empty vault.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores a row as an adapter wrote it before it had versions.
    pub fn insert_unversioned(&self, owner_id: Uuid, scope_id: Uuid, secrets: CredentialSecrets) {
        let stored = StoredCredentials {
            version: CredentialVersion::from_stored(None),
            secrets,
        };
        self.rows().insert(scope_id, Row { owner_id, stored });
    }

    /// Gives every row a new version and keeps its secrets, as the rotation of a data key does.
    pub fn reseal(&self) {
        for row in self.rows().values_mut() {
            row.stored.version = fresh();
        }
    }

    fn rows(&self) -> MutexGuard<'_, BTreeMap<Uuid, Row>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn fresh() -> CredentialVersion {
    CredentialVersion::from_stored(Some(Uuid::new_v4()))
}

impl CredentialVault for MemoryCredentialVault {
    async fn store(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        secrets: &CredentialSecrets,
    ) -> Result<(), CredentialVaultError> {
        let mut rows = self.rows();
        if rows
            .get(&scope_id)
            .is_some_and(|row| row.owner_id != owner_id)
        {
            return Err(CredentialVaultError::NotFound);
        }
        let stored = StoredCredentials {
            version: fresh(),
            secrets: secrets.clone(),
        };
        rows.insert(scope_id, Row { owner_id, stored });
        Ok(())
    }

    async fn load(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> Result<CredentialSecrets, CredentialVaultError> {
        let stored = self.load_version(owner_id, scope_id).await?;
        Ok(stored.secrets)
    }

    async fn delete(&self, owner_id: Uuid, scope_id: Uuid) -> Result<(), CredentialVaultError> {
        let mut rows = self.rows();
        match rows.get(&scope_id) {
            Some(row) if row.owner_id == owner_id => {
                rows.remove(&scope_id);
                Ok(())
            }
            _ => Err(CredentialVaultError::NotFound),
        }
    }
}

impl VersionedCredentialVault for MemoryCredentialVault {
    async fn load_version(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> Result<StoredCredentials, CredentialVaultError> {
        self.rows()
            .get(&scope_id)
            .filter(|row| row.owner_id == owner_id)
            .map(|row| row.stored.clone())
            .ok_or(CredentialVaultError::NotFound)
    }

    async fn replace_version(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        version: CredentialVersion,
        secrets: &CredentialSecrets,
    ) -> Result<Replacement, CredentialVaultError> {
        let mut rows = self.rows();
        let Some(row) = rows
            .get_mut(&scope_id)
            .filter(|row| row.owner_id == owner_id && row.stored.version == version)
        else {
            return Ok(Replacement::Stale);
        };
        row.stored = StoredCredentials {
            version: fresh(),
            secrets: secrets.clone(),
        };
        Ok(Replacement::Replaced(row.stored.version))
    }
}
