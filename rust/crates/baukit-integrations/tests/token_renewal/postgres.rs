//! Renewals of two instances on one PostgreSQL, with the vault and the claims of production.

use std::time::Duration;

use baukit_config::{LiveSecret, Secret};
use baukit_credential_vault::{
    CredentialVault as _, CredentialVaultError,
    managed::{
        CREDENTIALS_MIGRATION_SQL, DATA_KEYS_MIGRATION_SQL, KeyChange, KeyChangeLog, KeyRotation,
        ManagedKeyError, ManagedKeys, PassTime, PostgresCredentialVault, PostgresKeyRingStep,
        PostgresKeyRingStore, RingName, RootKey, RotationSchedule,
    },
};
use baukit_integrations::token_renewal::{
    ClaimOutcome, RenewalClaim, RenewalError, RenewalStore as _, TokenRenewals,
    postgres::{PostgresRenewalStore, TOKEN_RENEWALS_MIGRATION_SQL, erase_owner_renewals},
};
use baukit_test::{PostgresAppRole, PostgresTestContainer, PostgresTestOptions};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{
    Fault, FaultyVault, HOUR, OWNER, Provider, SCOPE, TestResult, WriteFault, access,
};

const LEASE: Duration = Duration::from_secs(60);
const OWNERS_SQL: &str = "CREATE TABLE owners (id uuid PRIMARY KEY);
    ALTER TABLE baukit_credentials ADD CONSTRAINT baukit_credentials_owner
        FOREIGN KEY (owner_id) REFERENCES owners (id) ON DELETE CASCADE;
    ALTER TABLE baukit_token_renewals ADD CONSTRAINT baukit_token_renewals_owner
        FOREIGN KEY (owner_id) REFERENCES owners (id) ON DELETE CASCADE;";

const APP_GRANTS_SQL: &str = "GRANT USAGE ON SCHEMA public TO renewal_app;
    ALTER DEFAULT PRIVILEGES IN SCHEMA public
        GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO renewal_app;";

struct NoLog;

impl KeyChangeLog<PostgresKeyRingStep> for NoLog {
    async fn record(
        &self,
        _: &mut PostgresKeyRingStep,
        _: &KeyChange,
    ) -> Result<(), ManagedKeyError> {
        Ok(())
    }
}

async fn migrate(pool: &PgPool) -> Result<(), sqlx::Error> {
    for sql in [
        DATA_KEYS_MIGRATION_SQL,
        CREDENTIALS_MIGRATION_SQL,
        TOKEN_RENEWALS_MIGRATION_SQL,
        OWNERS_SQL,
    ] {
        sqlx::raw_sql(sql).execute(pool).await?;
    }
    sqlx::query("INSERT INTO owners VALUES ($1)")
        .bind(OWNER)
        .execute(pool)
        .await?;
    Ok(())
}

struct Database {
    _container: PostgresTestContainer,
    pool: PgPool,
    vault: PostgresCredentialVault,
}

impl Database {
    async fn start() -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let container = baukit_test::start_postgres().await?;
        let pool = PgPool::connect(container.connection_url()).await?;
        migrate(&pool).await?;
        Self::with_pool(container, pool).await
    }

    /// The vault and the renewals use a login that owns no table and has only the rights that a
    /// product's migration grants.
    async fn with_restricted_login() -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let role = PostgresAppRole::new("renewal_app", "app")?.with_migration_grants_only();
        let container = PostgresTestOptions::new()
            .with_own_container()
            .with_app_role(role)
            .start()
            .await?;
        let owner = PgPool::connect(container.connection_url()).await?;
        sqlx::raw_sql(APP_GRANTS_SQL).execute(&owner).await?;
        migrate(&owner).await?;
        let url = container.app_connection_url().ok_or("no app role")?;
        let pool = PgPool::connect(url).await?;
        Self::with_pool(container, pool).await
    }

    async fn with_pool(
        container: PostgresTestContainer,
        pool: PgPool,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let root = LiveSecret::fixed(Secret::new(
            "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=".into(),
        ));
        let keys = ManagedKeys::new(
            PostgresKeyRingStore::new(pool.clone()),
            RingName::new("credentials")?,
            RootKey::new(root),
        );
        let vault = PostgresCredentialVault::new(pool.clone(), keys.clone());
        KeyRotation::new(keys, vault.clone(), NoLog, RotationSchedule::default())?
            .start(PassTime::StoreClock)
            .await?;
        Ok(Self {
            _container: container,
            pool,
            vault,
        })
    }

    fn renewals(
        &self,
        provider: &Provider,
    ) -> TokenRenewals<PostgresCredentialVault, PostgresRenewalStore, Provider> {
        let store = PostgresRenewalStore::new(self.pool.clone());
        TokenRenewals::new(self.vault.clone(), store, provider.clone())
    }

    async fn rows(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar("SELECT count(*) FROM baukit_token_renewals")
            .fetch_one(&self.pool)
            .await
    }
}

fn claim(id: u128) -> RenewalClaim {
    RenewalClaim {
        owner_id: OWNER,
        scope_id: SCOPE,
        claim_id: Uuid::from_u128(id),
    }
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn renewals_of_two_instances_send_one_request() -> TestResult {
    let database = Database::start().await?;
    let provider = Provider::new();
    let first = provider.connect(HOUR);
    database.vault.store(OWNER, SCOPE, &first).await?;

    let mut callers = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let renewals = database.renewals(&provider);
        let refused = first.clone();
        callers.spawn(async move { renewals.renew_refused(OWNER, SCOPE, &refused).await });
    }
    for result in callers.join_all().await {
        assert_eq!(access(&result?), "a2");
    }

    assert_eq!(provider.asked(), ["r1"]);
    assert!(provider.accepts(&database.vault.load(OWNER, SCOPE).await?));
    assert_eq!(database.rows().await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn a_dropped_handler_and_a_failing_database_keep_the_connection() -> TestResult {
    let database = Database::start().await?;
    let provider = Provider::closed();
    let first = provider.connect(HOUR);
    database.vault.store(OWNER, SCOPE, &first).await?;
    let vault = FaultyVault::new(
        database.vault.clone(),
        [WriteFault::Refused, WriteFault::AnswerLost],
    );
    let store = PostgresRenewalStore::new(database.pool.clone());
    let renewals = TokenRenewals::new(vault, store, provider.clone());

    tokio::select! {
        _ = renewals.renew_refused(OWNER, SCOPE, &first) => panic!("the provider has not answered"),
        () = provider.has_requests(1) => {}
    }
    provider.open();
    renewals.pending().stored().await;

    assert_eq!(provider.requests(), 1);
    assert!(provider.accepts(&database.vault.load(OWNER, SCOPE).await?));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn an_erased_owner_gets_no_row_back() -> TestResult {
    let database = Database::start().await?;
    let provider = Provider::closed();
    let first = provider.connect(HOUR);
    database.vault.store(OWNER, SCOPE, &first).await?;
    let renewals = database.renewals(&provider);
    let running = tokio::spawn({
        let (renewals, first) = (renewals.clone(), first.clone());
        async move { renewals.renew_refused(OWNER, SCOPE, &first).await }
    });
    provider.has_requests(1).await;

    assert_eq!(database.rows().await?, 1);
    sqlx::query("DELETE FROM owners WHERE id = $1")
        .bind(OWNER)
        .execute(&database.pool)
        .await?;
    provider.open();

    assert!(matches!(running.await?, Err(RenewalError::Disconnected)));
    let late = renewals.renew_refused(OWNER, SCOPE, &first).await;
    assert!(matches!(late, Err(RenewalError::Disconnected)));
    assert_eq!(database.rows().await?, 0);
    assert!(matches!(
        database.vault.load(OWNER, SCOPE).await,
        Err(CredentialVaultError::NotFound)
    ));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn without_the_foreign_key_a_late_claim_leaves_no_row() -> TestResult {
    let database = Database::start().await?;
    sqlx::raw_sql("DROP TABLE owners CASCADE")
        .execute(&database.pool)
        .await?;
    let provider = Provider::new();
    let renewals = database.renewals(&provider);

    let late = renewals
        .renew_refused(OWNER, SCOPE, &provider.connect(HOUR))
        .await;

    assert!(matches!(late, Err(RenewalError::Disconnected)));
    assert_eq!(database.rows().await?, 0);
    assert_eq!(provider.requests(), 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn the_pause_and_the_refusal_survive_a_restart() -> TestResult {
    let database = Database::start().await?;
    let provider = Provider::failing([Fault::Lost]);
    let first = provider.connect(HOUR);
    database.vault.store(OWNER, SCOPE, &first).await?;
    let ask = async || {
        let renewals = database.renewals(&provider);
        renewals.renew_refused(OWNER, SCOPE, &first).await.err()
    };

    for _ in 0..2 {
        assert!(matches!(ask().await, Some(RenewalError::TryLater { .. })));
    }
    assert_eq!(provider.requests(), 1);
    sqlx::query("UPDATE baukit_token_renewals SET retry_at = clock_timestamp()")
        .execute(&database.pool)
        .await?;
    for _ in 0..2 {
        assert!(matches!(ask().await, Some(RenewalError::NeedsReconnect)));
    }
    assert_eq!(provider.requests(), 2);

    let mut connection = database.pool.acquire().await?;
    assert_eq!(erase_owner_renewals(&mut connection, OWNER).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn one_of_many_claims_wins_and_its_repeat_confirms_it() -> TestResult {
    let database = Database::start().await?;
    let store = PostgresRenewalStore::new(database.pool.clone());

    let mut claims = tokio::task::JoinSet::new();
    for id in 1..=8 {
        let store = store.clone();
        claims.spawn(async move { (id, store.claim(&claim(id), LEASE).await) });
    }
    let mut winners = Vec::new();
    for (id, outcome) in claims.join_all().await {
        if outcome? != ClaimOutcome::Busy {
            winners.push(id);
        }
    }

    let [winner] = winners[..] else {
        panic!("the winners were {winners:?}");
    };
    let repeat = store.claim(&claim(winner), Duration::ZERO).await?;
    assert_eq!(repeat, ClaimOutcome::Claimed(None));
    let other = store.claim(&claim(99), LEASE).await?;
    assert_eq!(other, ClaimOutcome::Busy, "the repeat shortened the lease");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn a_login_with_grants_only_renews_disconnects_and_erases() -> TestResult {
    let database = Database::with_restricted_login().await?;
    let refused = sqlx::raw_sql("TRUNCATE baukit_token_renewals")
        .execute(&database.pool)
        .await;
    assert!(refused.is_err(), "the login has more than the grants");
    let provider = Provider::failing([Fault::Lost]);
    let first = provider.connect(HOUR);
    database.vault.store(OWNER, SCOPE, &first).await?;
    let renewals = database.renewals(&provider);

    let lost = renewals.renew_refused(OWNER, SCOPE, &first).await;
    assert!(matches!(lost, Err(RenewalError::TryLater { .. })));
    let mut connection = database.pool.acquire().await?;
    assert_eq!(erase_owner_renewals(&mut connection, OWNER).await?, 1);

    let second = provider.connect(HOUR);
    database.vault.store(OWNER, SCOPE, &second).await?;
    let renewed = renewals.renew_refused(OWNER, SCOPE, &second).await?;
    assert!(provider.accepts(&renewed));
    assert_eq!(database.rows().await?, 0);

    renewals.disconnect(OWNER, SCOPE).await?;
    assert!(matches!(
        database.vault.load(OWNER, SCOPE).await,
        Err(CredentialVaultError::NotFound)
    ));
    Ok(())
}
