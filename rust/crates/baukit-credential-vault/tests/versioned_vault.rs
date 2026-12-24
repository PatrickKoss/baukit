#![cfg(test)]
//! One set of rules for the versioned replace, on the memory vault and on PostgreSQL.

use std::path::PathBuf;

use baukit_credential_vault::{
    CredentialSecrets, CredentialVault as _, MemoryCredentialVault, Replacement,
    VersionedCredentialVault as _, check_versioned_vault_conformance,
    managed::{
        KeyRotation, ManagedKeys, PassTime, PostgresCredentialVault, PostgresKeyRingStore,
        RotationSchedule, erase_owner_credentials,
    },
};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{at, ring, root};

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const OWNER: Uuid = Uuid::from_u128(1);
const SCOPE: Uuid = Uuid::from_u128(2);
const RACERS: usize = 8;

#[tokio::test]
async fn memory_vault_follows_the_rules() -> TestResult {
    check_versioned_vault_conformance(&MemoryCredentialVault::new(), OWNER, SCOPE).await?;
    Ok(())
}

#[tokio::test]
async fn a_row_without_a_version_is_replaced_once() -> TestResult {
    let vault = MemoryCredentialVault::new();
    vault.insert_unversioned(OWNER, SCOPE, token("old")?);

    let read = vault.load_version(OWNER, SCOPE).await?;
    assert_eq!(read.version.stored(), None);
    let first = vault
        .replace_version(OWNER, SCOPE, read.version, &token("new")?)
        .await?;
    let second = vault
        .replace_version(OWNER, SCOPE, read.version, &token("late")?)
        .await?;

    assert!(matches!(first, Replacement::Replaced(version) if version.stored().is_some()));
    assert_eq!(second, Replacement::Stale);
    assert!(vault.load(OWNER, SCOPE).await? == token("new")?);
    Ok(())
}

fn token(value: &str) -> Result<CredentialSecrets, baukit_credential_vault::CredentialVaultError> {
    CredentialSecrets::new().with("token", value.as_bytes())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_vault_follows_the_rules_and_has_one_winner() -> TestResult {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let keys = ManagedKeys::new(PostgresKeyRingStore::new(pool.clone()), ring(), root(1));
    let vault = PostgresCredentialVault::new(pool.clone(), keys.clone());
    let rotation = KeyRotation::new(
        keys,
        vault.clone(),
        crate::vault_postgres::NoLog,
        RotationSchedule::default(),
    )?;
    rotation.start(PassTime::At(at(0))).await?;

    check_versioned_vault_conformance(&vault, OWNER, SCOPE).await?;

    vault.store(OWNER, SCOPE, &token("old")?).await?;
    let read = vault.load_version(OWNER, SCOPE).await?;
    let mut racers = tokio::task::JoinSet::new();
    for racer in 0..RACERS {
        let vault = vault.clone();
        racers.spawn(async move {
            let secrets = token(&racer.to_string())?;
            vault
                .replace_version(OWNER, SCOPE, read.version, &secrets)
                .await
        });
    }
    let outcomes = racers
        .join_all()
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    let stale = outcomes
        .iter()
        .filter(|outcome| **outcome == Replacement::Stale);
    assert_eq!(stale.count(), RACERS - 1);

    let read = vault.load_version(OWNER, SCOPE).await?;
    let mut connection = pool.acquire().await?;
    assert_eq!(erase_owner_credentials(&mut connection, OWNER).await?, 1);
    let late = vault
        .replace_version(OWNER, SCOPE, read.version, &token("late")?)
        .await?;
    assert_eq!(late, Replacement::Stale);
    Ok(())
}
