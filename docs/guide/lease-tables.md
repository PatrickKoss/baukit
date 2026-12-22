# Lease tables

Use [`baukit-jobs`](jobs.md) for background work. It has the claim, the lease and the retry already.
This page is for a table of your own that several processes claim rows from, such as exports or a
sweep that must run once.

`baukit check protocols` finds such a table and wants an entry in `models/protocols.toml` with a model
and a test. baukit ships both: the TLA+ model [Lease](../../models/Lease/README.md) and
`baukit_test::protocol::lease_conformance`. You write no TLA+ and copy no file. The model does not
count toward the cap of 2 TLA+ models per product.

## The rules

1. A claim takes a row only when it is free or its deadline has passed. One statement checks and sets it.
2. Every claim gets a new token: a random UUID, an attempt number or a generation. A worker name is no token,
   because a restarted worker has the same one.
3. Extend, release and finish compare the token in their `WHERE`. The ID alone is not enough: the worker may
   have lost the row to a newer claim.
4. Extend also checks that the deadline is still in the future.
5. A finished row is never claimed again, and no write changes it.
6. The store tells its caller when a write changed no row, so the worker stops.

## Example

### The table

```sql
CREATE TABLE exports (
    id uuid PRIMARY KEY,
    claim_token uuid,
    locked_until timestamptz,
    finished_at timestamptz
);
```

### The store

```rust
use sqlx::PgPool;
use uuid::Uuid;

pub struct ExportStore {
    pool: PgPool,
}

pub struct ExportClaim {
    pub id: Uuid,
    token: Uuid,
}

impl ExportStore {
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn claim(&self) -> Result<Option<ExportClaim>, sqlx::Error> {
        let token = Uuid::new_v4();
        let id = sqlx::query_scalar(
            "UPDATE exports SET claim_token = $1, locked_until = now() + interval '5 minutes' \
             WHERE id = (SELECT id FROM exports \
                 WHERE finished_at IS NULL AND (locked_until IS NULL OR locked_until <= now()) \
                 ORDER BY id LIMIT 1 FOR UPDATE SKIP LOCKED) \
             RETURNING id",
        )
        .bind(token)
        .fetch_optional(&self.pool)
        .await?;
        Ok(id.map(|id| ExportClaim { id, token }))
    }

    pub async fn extend(&self, claim: &ExportClaim) -> Result<bool, sqlx::Error> {
        self.write(
            "UPDATE exports SET locked_until = now() + interval '5 minutes' \
             WHERE id = $1 AND claim_token = $2 AND locked_until > now()",
            claim,
        )
        .await
    }

    pub async fn release(&self, claim: &ExportClaim) -> Result<bool, sqlx::Error> {
        self.write(
            "UPDATE exports SET claim_token = NULL, locked_until = NULL \
             WHERE id = $1 AND claim_token = $2",
            claim,
        )
        .await
    }

    pub async fn finish(&self, claim: &ExportClaim) -> Result<bool, sqlx::Error> {
        self.write(
            "UPDATE exports SET claim_token = NULL, locked_until = NULL, finished_at = now() \
             WHERE id = $1 AND claim_token = $2",
            claim,
        )
        .await
    }

    async fn write(&self, sql: &'static str, claim: &ExportClaim) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(sql)
            .bind(claim.id)
            .bind(claim.token)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() == 1)
    }
}
```

### The test

`LeaseStore` drives one row through your store. `reset` leaves exactly one row to claim, and `expire` lets
its deadline pass.

```rust
use baukit_test::protocol::{LeaseStore, LeaseWrite, lease_conformance};
use shop::exports::{ExportClaim, ExportStore};
use sqlx::PgPool;
use uuid::Uuid;

struct ExportLease {
    pool: PgPool,
    store: ExportStore,
}

const fn answer(applied: bool) -> LeaseWrite {
    if applied { LeaseWrite::Applied } else { LeaseWrite::Refused }
}

impl LeaseStore for ExportLease {
    type Lease = ExportClaim;
    type Error = sqlx::Error;

    async fn reset(&self) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM exports").execute(&self.pool).await?;
        sqlx::query("INSERT INTO exports (id) VALUES ($1)")
            .bind(Uuid::new_v4())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn claim(&self) -> Result<Option<ExportClaim>, sqlx::Error> {
        self.store.claim().await
    }

    async fn extend(&self, claim: &ExportClaim) -> Result<LeaseWrite, sqlx::Error> {
        Ok(answer(self.store.extend(claim).await?))
    }

    async fn release(&self, claim: &ExportClaim) -> Result<LeaseWrite, sqlx::Error> {
        Ok(answer(self.store.release(claim).await?))
    }

    async fn finish(&self, claim: &ExportClaim) -> Result<LeaseWrite, sqlx::Error> {
        Ok(answer(self.store.finish(claim).await?))
    }

    async fn expire(&self) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE exports SET locked_until = now() - interval '1 second' \
             WHERE locked_until IS NOT NULL",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn exports_follow_the_lease_protocol() -> Result<(), Box<dyn std::error::Error>> {
    let postgres = baukit_test::start_postgres_with_migrations("migrations").await?;
    let pool = PgPool::connect(postgres.connection_url()).await?;
    let store = ExportStore::new(pool.clone());
    lease_conformance(&ExportLease { pool, store }).await;
    Ok(())
}
```

### The entry

```toml
[[protocol]]
name = "export-lease"
table = "exports"
model = "baukit:Lease"
test = "backend/crates/shop/tests/exports.rs#exports_follow_the_lease_protocol"
```

## Other table shapes

| Your table | What to do in `LeaseStore` |
| --- | --- |
| Counts attempts instead of storing a token | `type Lease` is the attempt number. Never reset the count while the row lives. |
| Has a due time instead of a deadline | A claim moves the due time. `release` is the write that records a failure, with a due time of now. |
| Takes the time as an argument | Keep a clock in the test and let `expire` advance it. |
| Claims in batches | `claim` returns the one claimed row. `reset` leaves only that row. |
| Is a single row that the first claim inserts | `reset` deletes the row. |
| Has no way to extend, or its work never ends | Return `LeaseWrite::NotOffered`. A store needs `release` or `finish`. |
| Deletes a finished row | `finish` reports `Applied` from the deleted rows, and `expire` finds no row. |
| Does not report a lost lease | Return the number of changed rows from the store. The worker needs it too. |

## What the check covers

It races four claims for a free row and for an expired one, each ten times. It lets a claim lose the row after its
deadline and after its own release, and tries each write with the old claim. It extends a lease that has
ended, and it writes to a finished row. A failure names the scenario and the fix:

```text
lease conformance failed: takeover after expiry: release was applied for a claim that had lost the row to a newer claim. Compare the token or the attempt number in its WHERE, not only the ID
```

A release or finish after the deadline may be applied or refused, as long as nobody took the row over. The check
does not see how far `extend` moves the deadline, what the worker does after a refused write, or a write
to the table that bypasses the store. A cap on attempts or a cancellation is not part of the Lease model. A table with
those needs its own test for them, and often `baukit-jobs` fits better.
