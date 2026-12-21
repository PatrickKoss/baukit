//! A token refresh in the background that ends after the erasure of its owner.

use crate::postgres_database;

use baukit_config::{LiveSecret, Secret};
use baukit_credential_vault::{
    CredentialSecrets, CredentialVault as _, CredentialVaultError,
    managed::{
        CREDENTIALS_MIGRATION_SQL, KeyChange, KeyChangeLog, KeyRotation, ManagedKeyError,
        ManagedKeys, PassTime, PostgresCredentialVault, PostgresKeyRingStep, PostgresKeyRingStore,
        RingName, RootKey, RotationSchedule, erase_owner_credentials,
    },
};
use baukit_erasure::{
    ErasureError, ErasureService, IdentityRetention, NoAccountDeleter, PgUnitOfWork,
    PostgresErasureStore, ProductErasure, reject_fenced_subject, test_support::started_hash_keys,
};
use jiff::Timestamp;
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::{error::Error, time::Duration};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const SUBJECT: &str = "alice";
const OWNER: Uuid = Uuid::from_u128(7);
const SCOPE: Uuid = Uuid::from_u128(8);
const ROOT_KEY: &str = "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=";
const OWNERS: &str = "CREATE TABLE owners (id UUID PRIMARY KEY)";
const OWNER_KEY: &str = "ALTER TABLE baukit_credentials ADD CONSTRAINT baukit_credentials_owner \
     FOREIGN KEY (owner_id) REFERENCES owners (id) ON DELETE CASCADE";

struct IgnoredChanges;

impl KeyChangeLog<PostgresKeyRingStep> for IgnoredChanges {
    async fn record(
        &self,
        _: &mut PostgresKeyRingStep,
        _: &KeyChange,
    ) -> Result<(), ManagedKeyError> {
        Ok(())
    }
}

struct ConnectedAccounts;

impl ProductErasure for ConnectedAccounts {
    async fn erase(&self, work: &mut PgUnitOfWork, _subject: &str) -> Result<(), sqlx::Error> {
        erase_owner_credentials(work.connection(), OWNER).await?;
        sqlx::query("DELETE FROM owners WHERE id = $1")
            .bind(OWNER)
            .execute(work.connection())
            .await?;
        Ok(())
    }
}

fn tokens(value: &str) -> Result<CredentialSecrets, CredentialVaultError> {
    CredentialSecrets::new().with("refresh_token", value.as_bytes())
}

struct World {
    _container: postgres_database::TestDatabase,
    pool: PgPool,
    store: PostgresErasureStore,
    keys: ManagedKeys<PostgresKeyRingStore>,
    vault: PostgresCredentialVault,
}

impl World {
    async fn new() -> TestResult<Self> {
        Self::with_pool(PgPoolOptions::new()).await
    }

    async fn with_pool(options: PgPoolOptions) -> TestResult<Self> {
        let container = postgres_database::migrated_database().await?;
        let pool = options.connect(container.connection_url()).await?;
        let store = PostgresErasureStore::new(pool.clone(), started_hash_keys(&pool).await?);
        for migration in [CREDENTIALS_MIGRATION_SQL, OWNERS] {
            sqlx::raw_sql(migration).execute(&pool).await?;
        }
        sqlx::query("INSERT INTO owners VALUES ($1)")
            .bind(OWNER)
            .execute(&pool)
            .await?;
        let keys = ManagedKeys::new(
            PostgresKeyRingStore::new(pool.clone()),
            RingName::new("credentials")?,
            RootKey::new(LiveSecret::fixed(Secret::new(ROOT_KEY.to_owned()))),
        );
        let vault = PostgresCredentialVault::new(pool.clone(), keys.clone());
        KeyRotation::new(
            keys.clone(),
            vault.clone(),
            IgnoredChanges,
            RotationSchedule::default(),
        )?
        .start(PassTime::StoreClock)
        .await?;
        vault.store(OWNER, SCOPE, &tokens("first")?).await?;
        Ok(Self {
            _container: container,
            pool,
            store,
            keys,
            vault,
        })
    }

    async fn erase(&self) -> TestResult {
        ErasureService::new(
            self.store.clone(),
            IdentityRetention::<NoAccountDeleter>::Retain,
        )?
        .erase(
            SUBJECT,
            Some(Timestamp::now()),
            "credential-refresh-erasure-01",
            &ConnectedAccounts,
        )
        .await?;
        Ok(())
    }

    async fn credentials(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar("SELECT count(*) FROM baukit_credentials")
            .fetch_one(&self.pool)
            .await
    }

    /// The refresh job of the privacy guide, with `provider` as its call to the token endpoint.
    async fn refresh(&self, provider: impl Future<Output = TestResult>) -> TestResult {
        let started = Some(Timestamp::now());
        self.vault.load(OWNER, SCOPE).await?;
        reject_fenced_subject(&self.store, SUBJECT, started).await?;

        provider.await?;

        self.keys.active_keys().await?;
        let mut write = self.store.begin_guarded_write(SUBJECT, started).await?;
        self.vault
            .store_in(&mut write, OWNER, SCOPE, &tokens("second")?)
            .await?;
        write.commit().await?;
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_refresh_that_ends_after_the_erasure_stores_nothing() -> TestResult {
    let world = World::new().await?;
    world.refresh(async { Ok(()) }).await?;
    assert!(world.vault.load(OWNER, SCOPE).await? == tokens("second")?);

    let late = world.refresh(world.erase()).await;
    let error = late.err().ok_or("the late refresh was admitted")?;
    assert!(matches!(
        error.downcast_ref(),
        Some(ErasureError::ProfileErased)
    ));
    assert_eq!(world.credentials().await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_refresh_holds_one_connection_at_a_time() -> TestResult {
    let one_connection = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(5));
    let world = World::with_pool(one_connection).await?;
    world.refresh(async { Ok(()) }).await?;
    assert!(world.vault.load(OWNER, SCOPE).await? == tokens("second")?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_documented_owner_key_stops_a_late_store_outside_a_guarded_write() -> TestResult {
    let world = World::new().await?;
    sqlx::raw_sql(OWNER_KEY).execute(&world.pool).await?;
    world.erase().await?;
    let late = world.vault.store(OWNER, SCOPE, &tokens("second")?).await;
    assert!(matches!(late, Err(CredentialVaultError::Storage(_))));
    assert_eq!(world.credentials().await?, 0);
    Ok(())
}
