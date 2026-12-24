use uuid::Uuid;

use crate::{
    CredentialSecrets, CredentialVaultError, Replacement, StoredCredentials,
    VersionedCredentialVault,
};

const FIELD: &str = "token";

/// A broken rule of [`VersionedCredentialVault`].
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{scenario}: {detail}")]
pub struct VersionedVaultViolation {
    /// The scenario that failed.
    pub scenario: &'static str,
    /// What the vault did instead.
    pub detail: String,
}

struct Scope<'a, V> {
    vault: &'a V,
    scenario: &'static str,
    owner_id: Uuid,
    scope_id: Uuid,
}

fn secrets(value: &str) -> Result<CredentialSecrets, CredentialVaultError> {
    CredentialSecrets::new().with(FIELD, value.as_bytes())
}

impl<V: VersionedCredentialVault> Scope<'_, V> {
    fn failed(&self, detail: impl Into<String>) -> VersionedVaultViolation {
        VersionedVaultViolation {
            scenario: self.scenario,
            detail: detail.into(),
        }
    }

    fn done<T>(
        &self,
        result: Result<T, CredentialVaultError>,
    ) -> Result<T, VersionedVaultViolation> {
        result.map_err(|error| self.failed(error.to_string()))
    }

    async fn store(&self, value: &str) -> Result<(), VersionedVaultViolation> {
        let secrets = self.done(secrets(value))?;
        self.done(
            self.vault
                .store(self.owner_id, self.scope_id, &secrets)
                .await,
        )
    }

    async fn read(&self) -> Result<StoredCredentials, VersionedVaultViolation> {
        self.done(self.vault.load_version(self.owner_id, self.scope_id).await)
    }

    async fn replace(
        &self,
        owner_id: Uuid,
        read: &StoredCredentials,
        value: &str,
    ) -> Result<Replacement, VersionedVaultViolation> {
        let secrets = self.done(secrets(value))?;
        self.done(
            self.vault
                .replace_version(owner_id, self.scope_id, read.version, &secrets)
                .await,
        )
    }

    async fn expect_replaced(
        &self,
        read: &StoredCredentials,
        value: &str,
    ) -> Result<(), VersionedVaultViolation> {
        let Replacement::Replaced(version) = self.replace(self.owner_id, read, value).await? else {
            return Err(self.failed("the current version was stale"));
        };
        let now = self.expect(value).await?;
        if now.version != version || now.version == read.version {
            return Err(self.failed("the replace did not answer with the new version"));
        }
        Ok(())
    }

    async fn expect_stale(
        &self,
        owner_id: Uuid,
        read: &StoredCredentials,
    ) -> Result<(), VersionedVaultViolation> {
        match self.replace(owner_id, read, "late").await? {
            Replacement::Stale => Ok(()),
            Replacement::Replaced(_) => Err(self.failed("a stale replace stored its secrets")),
        }
    }

    async fn expect(&self, value: &str) -> Result<StoredCredentials, VersionedVaultViolation> {
        let stored = self.read().await?;
        if stored.secrets.get(FIELD) != Some(value.as_bytes()) {
            return Err(self.failed(format!("the scope does not hold {value:?}")));
        }
        let loaded = self.done(self.vault.load(self.owner_id, self.scope_id).await)?;
        if loaded != stored.secrets {
            return Err(self.failed("load and load_version differ"));
        }
        Ok(stored)
    }
}

/// Checks the rules of [`VersionedCredentialVault`] on an empty scope of `owner_id`, which can
/// store there. The scope is gone at the end.
///
/// # Errors
///
/// The first [`VersionedVaultViolation`].
pub async fn check_versioned_vault_conformance<V: VersionedCredentialVault>(
    vault: &V,
    owner_id: Uuid,
    scope_id: Uuid,
) -> Result<(), VersionedVaultViolation> {
    let scope = |scenario| Scope {
        vault,
        scenario,
        owner_id,
        scope_id,
    };

    let current = scope("replace of the current version");
    current.store("first").await?;
    let first = current.expect("first").await?;
    current.expect_replaced(&first, "second").await?;

    let replaced = scope("replace after another replace");
    replaced.expect_stale(owner_id, &first).await?;
    let second = replaced.expect("second").await?;

    let stored = scope("replace after a store of the same secrets");
    stored.store("second").await?;
    stored.expect_stale(owner_id, &second).await?;
    let again = stored.expect("second").await?;

    let foreign = scope("replace by another owner");
    foreign.expect_stale(Uuid::new_v4(), &again).await?;
    foreign.expect("second").await?;

    let racing = scope("two replaces of one version");
    let outcomes = [
        racing.replace(owner_id, &again, "left").await?,
        racing.replace(owner_id, &again, "right").await?,
    ];
    if outcomes[1] != Replacement::Stale || outcomes[0] == Replacement::Stale {
        return Err(racing.failed(format!("the answers were {outcomes:?}")));
    }
    let left = racing.expect("left").await?;

    let deleted = scope("replace after a delete");
    deleted.done(vault.delete(owner_id, scope_id).await)?;
    deleted.expect_stale(owner_id, &left).await?;
    match vault.load_version(owner_id, scope_id).await {
        Err(CredentialVaultError::NotFound) => Ok(()),
        Err(error) => Err(deleted.failed(error.to_string())),
        Ok(_) => Err(deleted.failed("the scope is back")),
    }
}
