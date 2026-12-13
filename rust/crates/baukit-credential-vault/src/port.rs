use std::future::Future;

use uuid::Uuid;

use crate::{error::CredentialVaultError, model::CredentialSecrets};

/// Storage-neutral port for credentials held on behalf of an owner.
///
/// Baukit ships the envelope encryption in [`crate::CredentialCipher`]; the
/// storage adapter stays product-local, because the row shape, the ownership
/// join, and the soft-delete rules belong to the product's schema. An adapter
/// encrypts on [`CredentialVault::store`] and decrypts on
/// [`CredentialVault::load`], and never persists plaintext.
///
/// `owner_id` is the principal the credentials belong to, and `scope_id`
/// identifies the individual credential set, such as one linked third-party
/// connection. Every method takes both, and an adapter enforces ownership in the
/// same statement.
pub trait CredentialVault: Send + Sync + 'static {
    /// Stores or replaces the secrets for one scope owned by `owner_id`.
    ///
    /// Returns [`CredentialVaultError::NotFound`] when the owner does not own
    /// an active scope with that id.
    fn store(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        secrets: &CredentialSecrets,
    ) -> impl Future<Output = Result<(), CredentialVaultError>> + Send;

    /// Loads and decrypts the secrets stored for one scope owned by `owner_id`.
    ///
    /// Returns [`CredentialVaultError::NotFound`] when the owner has no
    /// credentials for that scope. A scope of another owner gives the same result.
    fn load(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> impl Future<Output = Result<CredentialSecrets, CredentialVaultError>> + Send;

    /// Removes the secrets for one scope owned by `owner_id`.
    fn delete(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> impl Future<Output = Result<(), CredentialVaultError>> + Send;
}
