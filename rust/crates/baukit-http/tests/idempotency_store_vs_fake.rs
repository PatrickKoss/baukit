#![cfg(test)]
//! Holds [`MemoryIdempotencyReceipts`] equal to PostgreSQL on generated command streams.

use std::{error::Error as StdError, num::NonZeroU32, time::Duration};

use baukit_http::{
    ClaimError, Claimed, IdempotencyError, IdempotencyReceipts, MemoryIdempotencyReceipts,
    MemoryReceiptTransaction, PostgresIdempotencyReceipts, ReceiptRequest, ReceiptRetention,
    StoredAnswer, erase_owner_idempotency_receipts, purge_idempotency_answers,
    purge_idempotency_receipts,
};
use baukit_test::{DifferentialConfig, DifferentialRng, DifferentialSubject, assert_differential};
use jiff::{SignedDuration, Timestamp};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::idempotency_store::{Shop, TestError, created, request};

const OWNERS: usize = 2;
const KEYS: [&str; 3] = ["key-0", "key-1", "key-2"];
const BODIES: [&str; 2] = ["milk", "bread"];
const START_SECOND: i64 = 1_800_000_000;
const ANSWER_SECONDS: i64 = 30;
const REFUSAL_SECONDS: i64 = 30;

#[derive(Clone, Copy, Debug)]
enum End {
    Commit,
    Unfinished,
    Rollback,
}

#[derive(Clone, Copy, Debug)]
struct Send {
    owner: usize,
    key: usize,
    body: usize,
}

#[derive(Clone, Copy, Debug)]
enum Command {
    Advance(i64),
    Send(Send, End),
    /// A second request with the key while the first one runs.
    Overlap(Send),
    /// A second claim of the key in one transaction, after the first one finished.
    Again(Send),
    PurgeAnswers(NonZeroU32),
    PurgeReceipts(NonZeroU32),
    Erase(usize),
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let send = Send {
        owner: rng.index(OWNERS),
        key: rng.index(KEYS.len()),
        body: rng.index(BODIES.len()),
    };
    let limit = NonZeroU32::MIN.saturating_add(u32::try_from(rng.below(3)).unwrap_or(0));
    match rng.below(14) {
        0..=2 => Command::Advance(i64::try_from(rng.below(25)).unwrap_or(0)),
        3..=5 => Command::Send(send, End::Commit),
        6 => Command::Send(send, End::Unfinished),
        7 => Command::Send(send, End::Rollback),
        8 => Command::Overlap(send),
        9 => Command::Again(send),
        10 | 11 => Command::PurgeAnswers(limit),
        12 => Command::PurgeReceipts(limit),
        _ => Command::Erase(send.owner),
    }
}

#[derive(Debug, Eq, PartialEq)]
enum Seen {
    Nothing,
    Count(u64),
    Fresh { committed: bool },
    Replay(StoredAnswer),
    Refused(IdempotencyError),
    Second(Box<Seen>),
    Failed,
}

trait Store {
    type Receipts: IdempotencyReceipts;
    type Open;

    fn receipts(&self) -> &Self::Receipts;
    async fn open(&self) -> Result<Self::Open, TestError>;
    fn connection(
        open: &mut Self::Open,
    ) -> &mut <Self::Receipts as IdempotencyReceipts>::Connection;
    async fn commit(open: Self::Open) -> bool;
    /// Returns once the locks of the transaction are free.
    async fn rollback(open: Self::Open) -> Result<(), TestError>;
    async fn purge_answers(&self, now: Timestamp, limit: NonZeroU32) -> Result<u64, TestError>;
    async fn purge_receipts(&self, now: Timestamp, limit: NonZeroU32) -> Result<u64, TestError>;
    async fn erase(&self, owner: &str) -> Result<u64, TestError>;
}

struct Rows {
    pool: PgPool,
    receipts: PostgresIdempotencyReceipts,
}

impl Store for Rows {
    type Receipts = PostgresIdempotencyReceipts;
    type Open = Transaction<'static, Postgres>;

    fn receipts(&self) -> &PostgresIdempotencyReceipts {
        &self.receipts
    }
    async fn open(&self) -> Result<Self::Open, TestError> {
        Ok(self.pool.begin().await?)
    }
    fn connection(open: &mut Self::Open) -> &mut sqlx::PgConnection {
        open
    }
    async fn commit(open: Self::Open) -> bool {
        open.commit().await.is_ok()
    }
    async fn rollback(open: Self::Open) -> Result<(), TestError> {
        Ok(open.rollback().await?)
    }
    async fn purge_answers(&self, now: Timestamp, limit: NonZeroU32) -> Result<u64, TestError> {
        Ok(purge_idempotency_answers(&self.pool, now, limit).await?)
    }
    async fn purge_receipts(&self, now: Timestamp, limit: NonZeroU32) -> Result<u64, TestError> {
        Ok(purge_idempotency_receipts(&self.pool, now, limit).await?)
    }
    async fn erase(&self, owner: &str) -> Result<u64, TestError> {
        Ok(erase_owner_idempotency_receipts(&self.pool, owner).await?)
    }
}

impl Store for MemoryIdempotencyReceipts {
    type Receipts = Self;
    type Open = MemoryReceiptTransaction;

    fn receipts(&self) -> &Self {
        self
    }
    async fn open(&self) -> Result<Self::Open, TestError> {
        Ok(self.begin())
    }
    fn connection(open: &mut Self::Open) -> &mut MemoryReceiptTransaction {
        open
    }
    async fn commit(open: Self::Open) -> bool {
        open.commit().is_ok()
    }
    async fn rollback(open: Self::Open) -> Result<(), TestError> {
        drop(open);
        Ok(())
    }
    async fn purge_answers(&self, now: Timestamp, limit: NonZeroU32) -> Result<u64, TestError> {
        Ok(Self::purge_answers(self, now, limit))
    }
    async fn purge_receipts(&self, now: Timestamp, limit: NonZeroU32) -> Result<u64, TestError> {
        Ok(Self::purge_receipts(self, now, limit))
    }
    async fn erase(&self, owner: &str) -> Result<u64, TestError> {
        Ok(self.erase_owner(owner))
    }
}

struct Driver<S> {
    store: S,
    owners: [Uuid; OWNERS],
    now: Timestamp,
}

fn refusal<E: StdError + 'static>(error: &ClaimError<E>) -> Seen {
    match error {
        ClaimError::Refused(error) => Seen::Refused(*error),
        ClaimError::Store(_) => Seen::Failed,
    }
}

impl<S: Store> Driver<S> {
    fn request(&self, send: Send) -> ReceiptRequest {
        request(
            self.owners[send.owner],
            "create_note",
            KEYS[send.key],
            BODIES[send.body],
        )
    }

    async fn claim(&self, open: &mut S::Open, send: Send, finish: bool) -> Result<Seen, TestError> {
        let receipts = self.store.receipts();
        let connection = S::connection(open);
        let claim = match receipts
            .claim(connection, &self.request(send), self.now)
            .await
        {
            Ok(Claimed::Fresh(claim)) => claim,
            Ok(Claimed::Replay(answer)) => return Ok(Seen::Replay(answer)),
            Err(error) => return Ok(refusal(&error)),
        };
        if finish {
            receipts
                .finish(connection, claim, &created(BODIES[send.body]))
                .await?;
        }
        Ok(Seen::Fresh { committed: false })
    }

    async fn send(&self, send: Send, end: End) -> Result<Seen, TestError> {
        let mut open = self.store.open().await?;
        let finish = !matches!(end, End::Unfinished);
        let seen = self.claim(&mut open, send, finish).await?;
        if seen != (Seen::Fresh { committed: false }) || matches!(end, End::Rollback) {
            S::rollback(open).await?;
            return Ok(seen);
        }
        Ok(Seen::Fresh {
            committed: S::commit(open).await,
        })
    }

    async fn overlap(&self, send: Send) -> Result<Seen, TestError> {
        let mut first = self.store.open().await?;
        let seen = self.claim(&mut first, send, true).await?;
        if seen != (Seen::Fresh { committed: false }) {
            S::rollback(first).await?;
            return Ok(seen);
        }
        let mut second = self.store.open().await?;
        let seen = self.claim(&mut second, send, true).await?;
        S::rollback(second).await?;
        S::commit(first).await;
        Ok(Seen::Second(Box::new(seen)))
    }

    async fn again(&self, send: Send) -> Result<Seen, TestError> {
        let mut open = self.store.open().await?;
        self.claim(&mut open, send, true).await?;
        let seen = self.claim(&mut open, send, true).await?;
        S::commit(open).await;
        Ok(Seen::Second(Box::new(seen)))
    }

    async fn run(&mut self, command: Command) -> Result<Seen, TestError> {
        match command {
            Command::Advance(seconds) => {
                self.now += SignedDuration::from_secs(seconds);
                Ok(Seen::Nothing)
            }
            Command::Send(send, end) => self.send(send, end).await,
            Command::Overlap(send) => self.overlap(send).await,
            Command::Again(send) => self.again(send).await,
            Command::PurgeAnswers(limit) => Ok(Seen::Count(
                self.store.purge_answers(self.now, limit).await?,
            )),
            Command::PurgeReceipts(limit) => Ok(Seen::Count(
                self.store.purge_receipts(self.now, limit).await?,
            )),
            Command::Erase(owner) => {
                let owner = self.owners[owner].to_string();
                Ok(Seen::Count(self.store.erase(&owner).await?))
            }
        }
    }
}

impl<S: Store> DifferentialSubject<Command> for Driver<S> {
    type Output = Result<Seen, String>;

    async fn apply(&mut self, command: &Command) -> Self::Output {
        self.run(*command).await.map_err(|error| error.to_string())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn memory_receipts_match_postgres_on_generated_streams() -> Result<(), TestError> {
    let shop = Shop::start().await?;
    let owners = [shop.owner().await?, shop.owner().await?];
    let now = Timestamp::from_second(START_SECOND)?;
    let retention = ReceiptRetention::new(
        SignedDuration::from_secs(ANSWER_SECONDS),
        SignedDuration::from_secs(REFUSAL_SECONDS),
    );
    assert_differential(
        DifferentialConfig::default(),
        || generate,
        async || {
            sqlx::query("DELETE FROM baukit_idempotency_receipts")
                .execute(&shop.pool)
                .await
                .map_err(|error| error.to_string())?;
            let receipts = PostgresIdempotencyReceipts::new()
                .with_retention(retention)
                .with_claim_wait(Duration::from_millis(5));
            Ok::<_, String>(Driver {
                store: Rows {
                    pool: shop.pool.clone(),
                    receipts,
                },
                owners,
                now,
            })
        },
        async || {
            Ok::<_, String>(Driver {
                store: MemoryIdempotencyReceipts::new().with_retention(retention),
                owners,
                now,
            })
        },
    )
    .await;
    Ok(())
}
