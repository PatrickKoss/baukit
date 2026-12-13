#![cfg(test)]
use baukit_config::{Validate, ValidationErrors};
use baukit_credential_vault::{
    CredentialSecrets, CredentialVault, CredentialVaultConfig, CredentialVaultError,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct ProductConfig {
    credential_vault: CredentialVaultConfig,
}

impl Validate for ProductConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        self.credential_vault.validate()
    }
}

struct PostgresCredentialVault;

impl CredentialVault for PostgresCredentialVault {
    async fn store(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        secrets: &CredentialSecrets,
    ) -> Result<(), CredentialVaultError> {
        let _ = (owner_id, scope_id, secrets);
        Ok(())
    }

    async fn load(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> Result<CredentialSecrets, CredentialVaultError> {
        let _ = (owner_id, scope_id);
        Err(CredentialVaultError::NotFound)
    }

    async fn delete(&self, owner_id: Uuid, scope_id: Uuid) -> Result<(), CredentialVaultError> {
        let _ = (owner_id, scope_id);
        Ok(())
    }
}

fn assert_vault(_vault: &impl CredentialVault) {}

#[test]
fn readme_product_config_and_port_implementation_compile() {
    let config = ProductConfig::default();
    assert!(config.validate().is_ok());
    assert_vault(&PostgresCredentialVault);
}
