#![cfg(test)]
//! [`PostgresIdempotencyReceipts`] through a login that owns nothing and has only the rights that
//! the migrations grant.

use std::{error::Error, time::Duration};

use axum::http::{HeaderValue, StatusCode};
use baukit_core::maintenance::PURGE_BATCH;
use baukit_http::{
    ClaimError, Claimed, IdempotencyError, IdempotencyKeyRule, IdempotencyReceipts,
    POSTGRES_IDEMPOTENCY_RECEIPTS_MIGRATION_SQL, PostgresIdempotencyReceipts, ReceiptRequest,
    ReceiptRetention, StoredAnswer, erase_owner_idempotency_receipts, idempotency_purges,
    purge_idempotency_receipts,
};
use baukit_test::{PostgresAppRole, PostgresTestContainer, PostgresTestOptions};
use jiff::{SignedDuration, Timestamp};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

pub(crate) type TestError = Box<dyn Error + Send + Sync>;

const SHOP_MIGRATION: &str = "\
    CREATE TABLE owners (id uuid PRIMARY KEY); \
    CREATE TABLE notes ( \
        id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, \
        owner_id uuid NOT NULL REFERENCES owners (id) ON DELETE CASCADE, \
        operation text NOT NULL, \
        body text NOT NULL \
    ); \
    ALTER TABLE baukit_idempotency_receipts ADD COLUMN owner_id uuid NOT NULL \
        GENERATED ALWAYS AS (owner::uuid) STORED REFERENCES owners (id) ON DELETE CASCADE; \
    CREATE INDEX baukit_idempotency_receipts_owner_idx ON baukit_idempotency_receipts (owner_id); \
    GRANT SELECT, INSERT, UPDATE, DELETE ON owners, notes, baukit_idempotency_receipts TO shop_app;";
const OPERATION: &str = "create_note";
const KEY: &str = "6a0d6a43-4b0e-4f57-9d1a-6a4a3a3f0f10";
const HOUR: SignedDuration = SignedDuration::from_hours(1);
const DAY: SignedDuration = SignedDuration::from_hours(24);
const SHORT_WAIT: Duration = Duration::from_millis(100);
const DEADLINE: Duration = Duration::from_secs(30);

pub(crate) struct Shop {
    pub(crate) pool: PgPool,
    pub(crate) receipts: PostgresIdempotencyReceipts,
    _container: PostgresTestContainer,
    _migrations: tempfile::TempDir,
}

pub(crate) fn request(owner: Uuid, operation: &str, key: &str, body: &str) -> ReceiptRequest {
    let value = HeaderValue::from_str(key).expect("a test key is a header value");
    let key = IdempotencyKeyRule::new(1, 128)
        .parse(&value)
        .expect("a test key is valid");
    ReceiptRequest::new(&owner.to_string(), operation, &key, body.as_bytes())
}

pub(crate) fn created(body: &str) -> StoredAnswer {
    StoredAnswer::new(StatusCode::CREATED, body.as_bytes().to_vec()).expect("201 is a success")
}

impl Shop {
    pub(crate) async fn start() -> Result<Self, TestError> {
        let migrations = tempfile::tempdir()?;
        std::fs::write(
            migrations.path().join("0001_receipts.sql"),
            POSTGRES_IDEMPOTENCY_RECEIPTS_MIGRATION_SQL,
        )?;
        std::fs::write(migrations.path().join("0002_shop.sql"), SHOP_MIGRATION)?;
        let container = PostgresTestOptions::new()
            .with_app_role(PostgresAppRole::new("shop_app", "app")?.with_migration_grants_only())
            .with_migrations(migrations.path())
            .start()
            .await?;
        let login = container.app_connection_url().ok_or("no app role")?;
        Ok(Self {
            pool: PgPool::connect(login).await?,
            receipts: PostgresIdempotencyReceipts::new()
                .with_retention(ReceiptRetention::new(DAY, DAY)),
            _container: container,
            _migrations: migrations,
        })
    }

    pub(crate) async fn owner(&self) -> Result<Uuid, sqlx::Error> {
        let owner = Uuid::new_v4();
        sqlx::query("INSERT INTO owners (id) VALUES ($1)")
            .bind(owner)
            .execute(&self.pool)
            .await?;
        Ok(owner)
    }

    pub(crate) async fn notes(&self, owner: Uuid) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar("SELECT count(*) FROM notes WHERE owner_id = $1")
            .bind(owner)
            .fetch_one(&self.pool)
            .await
    }

    pub(crate) async fn receipts(&self, owner: Uuid) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar("SELECT count(*) FROM baukit_idempotency_receipts WHERE owner = $1")
            .bind(owner.to_string())
            .fetch_one(&self.pool)
            .await
    }

    /// Runs one request to its commit and returns whether it applied the effect.
    async fn send(
        &self,
        owner: Uuid,
        body: &str,
        now: Timestamp,
    ) -> Result<(bool, StoredAnswer), ClaimError<sqlx::Error>> {
        let mut transaction = self.pool.begin().await.map_err(ClaimError::Store)?;
        let sent = self.apply(&mut transaction, owner, body, now).await?;
        transaction.commit().await.map_err(ClaimError::Store)?;
        Ok(sent)
    }

    async fn apply(
        &self,
        connection: &mut PgConnection,
        owner: Uuid,
        body: &str,
        now: Timestamp,
    ) -> Result<(bool, StoredAnswer), ClaimError<sqlx::Error>> {
        let request = request(owner, OPERATION, KEY, body);
        let claim = match self.receipts.claim(connection, &request, now).await? {
            Claimed::Replay(answer) => return Ok((false, answer)),
            Claimed::Fresh(claim) => claim,
        };
        insert_note(connection, owner, OPERATION, body)
            .await
            .map_err(ClaimError::Store)?;
        let answer = created(body);
        self.receipts
            .finish(connection, claim, &answer)
            .await
            .map_err(ClaimError::Store)?;
        Ok((true, answer))
    }
}

pub(crate) async fn insert_note(
    connection: &mut PgConnection,
    owner: Uuid,
    operation: &str,
    body: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO notes (owner_id, operation, body) VALUES ($1, $2, $3)")
        .bind(owner)
        .bind(operation)
        .bind(body)
        .execute(connection)
        .await?;
    Ok(())
}

async fn lock_timeout(connection: &mut PgConnection) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT current_setting('lock_timeout')")
        .fetch_one(connection)
        .await
}

async fn begin_with_lock_timeout(
    pool: &PgPool,
) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '7s'")
        .execute(&mut *transaction)
        .await?;
    Ok(transaction)
}

fn sqlstate(error: &ClaimError<sqlx::Error>) -> Option<String> {
    let ClaimError::Store(error) = error else {
        return None;
    };
    Some(error.as_database_error()?.code()?.into_owned())
}

/// Waits until a statement of another connection waits for a lock.
async fn until_blocked(pool: &PgPool) -> Result<(), TestError> {
    let blocked = async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock')",
            )
            .fetch_one(pool)
            .await?;
            if waiting {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    Ok(tokio::time::timeout(DEADLINE, blocked).await??)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_receipt_replays_then_refuses_and_is_forgotten_last() -> Result<(), TestError> {
    let shop = Shop::start().await?;
    let owner = shop.owner().await?;
    let purges = idempotency_purges(&shop.pool);
    let [purge] = purges.as_slice() else {
        return Err("expected one purge".into());
    };
    let start = Timestamp::now();
    let first = shop.send(owner, "milk", start).await?;
    assert!(first.0);

    let repeat = shop.send(owner, "milk", start + HOUR).await?;
    assert_eq!(repeat, (false, first.1));

    let expired = start + DAY;
    for purged in [false, true] {
        if purged {
            assert_eq!(purge.batch(expired).await?.deleted, 0);
        }
        let refused = shop.send(owner, "milk", expired).await;
        assert!(
            matches!(refused, Err(ClaimError::Refused(IdempotencyError::Expired))),
            "purged: {purged}, got {refused:?}"
        );
    }
    let bodies: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM baukit_idempotency_receipts WHERE owner = $1 AND body IS NOT NULL",
    )
    .bind(owner.to_string())
    .fetch_one(&shop.pool)
    .await?;
    assert_eq!((bodies, shop.notes(owner).await?), (0, 1));

    assert_eq!(purge.batch(expired + DAY).await?.deleted, 1);
    assert!(shop.send(owner, "milk", expired + DAY).await?.0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_rejected_request_leaves_no_receipt_and_the_key_runs_again() -> Result<(), TestError> {
    let shop = Shop::start().await?;
    let owner = shop.owner().await?;
    let now = Timestamp::now();
    let mut transaction = shop.pool.begin().await?;
    let claimed = shop
        .receipts
        .claim(
            &mut transaction,
            &request(owner, OPERATION, KEY, "milk"),
            now,
        )
        .await?;
    assert!(matches!(claimed, Claimed::Fresh(_)));
    transaction.rollback().await?;
    assert_eq!(shop.receipts(owner).await?, 0);

    assert!(shop.send(owner, "milk", now).await?.0);
    assert_eq!(shop.notes(owner).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_effect_without_its_answer_cannot_commit() -> Result<(), TestError> {
    let shop = Shop::start().await?;
    let owner = shop.owner().await?;
    let mut transaction = shop.pool.begin().await?;
    let claimed = shop
        .receipts
        .claim(
            &mut transaction,
            &request(owner, OPERATION, KEY, "milk"),
            Timestamp::now(),
        )
        .await?;
    assert!(matches!(claimed, Claimed::Fresh(_)));
    insert_note(&mut transaction, owner, OPERATION, "milk").await?;
    let refused = transaction.commit().await.map_err(ClaimError::Store);
    let state = refused.as_ref().err().and_then(sqlstate);
    assert_eq!(state.as_deref(), Some("23000"), "{refused:?}");
    assert_eq!(
        (shop.notes(owner).await?, shop.receipts(owner).await?),
        (0, 0)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_claim_gives_up_alone_and_leaves_the_lock_timeout_of_its_caller() -> Result<(), TestError>
{
    let shop = Shop::start().await?;
    let owner = shop.owner().await?;
    let now = Timestamp::now();
    let mut first = begin_with_lock_timeout(&shop.pool).await?;
    assert!(shop.apply(&mut first, owner, "milk", now).await?.0);
    assert_eq!(lock_timeout(&mut first).await?, "7s");

    let mut second = begin_with_lock_timeout(&shop.pool).await?;
    let impatient = shop.receipts.with_claim_wait(SHORT_WAIT);
    let refused = impatient
        .claim(&mut second, &request(owner, OPERATION, KEY, "milk"), now)
        .await;
    assert!(
        matches!(
            refused,
            Err(ClaimError::Refused(IdempotencyError::InProgress))
        ),
        "{refused:?}"
    );
    assert_eq!(lock_timeout(&mut second).await?, "7s");
    insert_note(&mut second, owner, "audit", "refused").await?;
    second.commit().await?;
    first.commit().await?;
    assert_eq!(shop.notes(owner).await?, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_purge_leaves_the_receipt_that_a_retry_reads() -> Result<(), TestError> {
    let shop = Shop::start().await?;
    let owner = shop.owner().await?;
    let now = Timestamp::now();
    let later = now + DAY + DAY;
    shop.send(owner, "milk", now).await?;

    let mut retry = shop.pool.begin().await?;
    assert!(!shop.apply(&mut retry, owner, "milk", now).await?.0);
    let purge = purge_idempotency_receipts(&shop.pool, later, PURGE_BATCH);
    let during = tokio::time::timeout(DEADLINE, purge)
        .await
        .map_err(|_| "the purge waited for the retry")??;
    assert_eq!(during, 0);
    retry.commit().await?;
    assert_eq!(
        purge_idempotency_receipts(&shop.pool, later, PURGE_BATCH).await?,
        1
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_claim_that_meets_a_running_purge_runs_as_new() -> Result<(), TestError> {
    let shop = Shop::start().await?;
    let owner = shop.owner().await?;
    let now = Timestamp::now();
    shop.send(owner, "milk", now).await?;

    let mut purge = shop.pool.begin().await?;
    let deleted = purge_idempotency_receipts(&mut *purge, now + DAY + DAY, PURGE_BATCH).await?;
    assert_eq!(deleted, 1);
    let (sent, purged) = tokio::join!(shop.send(owner, "milk", now), async {
        until_blocked(&shop.pool).await?;
        purge.commit().await?;
        Ok::<_, TestError>(())
    });
    purged?;
    assert!(sent?.0);
    assert_eq!(shop.receipts(owner).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn no_receipt_outlives_the_erasure_of_its_owner() -> Result<(), TestError> {
    let shop = Shop::start().await?;
    let owner = shop.owner().await?;
    let now = Timestamp::now();
    let mut running = shop.pool.begin().await?;
    assert!(shop.apply(&mut running, owner, "milk", now).await?.0);

    let erase = async {
        let mut erasure = shop.pool.begin().await?;
        erase_owner_idempotency_receipts(&mut *erasure, &owner.to_string()).await?;
        sqlx::query("DELETE FROM owners WHERE id = $1")
            .bind(owner)
            .execute(&mut *erasure)
            .await?;
        erasure.commit().await
    };
    let (erased, committed) = tokio::join!(erase, async {
        until_blocked(&shop.pool).await?;
        running.commit().await?;
        Ok::<_, TestError>(())
    });
    erased?;
    committed?;
    assert_eq!(
        (shop.receipts(owner).await?, shop.notes(owner).await?),
        (0, 0)
    );

    let late = shop.send(owner, "milk", now).await;
    let state = late.as_ref().err().and_then(sqlstate);
    assert_eq!(state.as_deref(), Some("23503"), "{late:?}");
    assert_eq!(shop.receipts(owner).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn repeatable_read_ends_the_waiting_claim_without_a_second_effect() -> Result<(), TestError> {
    let shop = Shop::start().await?;
    let owner = shop.owner().await?;
    let now = Timestamp::now();
    let mut first = shop.pool.begin().await?;
    assert!(shop.apply(&mut first, owner, "milk", now).await?.0);

    let second = async {
        let mut transaction = shop.pool.begin().await.map_err(ClaimError::Store)?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *transaction)
            .await
            .map_err(ClaimError::Store)?;
        shop.apply(&mut transaction, owner, "milk", now).await
    };
    let (second, committed) = tokio::join!(second, async {
        until_blocked(&shop.pool).await?;
        first.commit().await?;
        Ok::<_, TestError>(())
    });
    committed?;
    let state = second.as_ref().err().and_then(sqlstate);
    assert_eq!(state.as_deref(), Some("40001"), "{second:?}");
    assert_eq!(shop.notes(owner).await?, 1);
    Ok(())
}
