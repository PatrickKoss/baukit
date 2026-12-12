# The erasure service runs on a storage port

Since 0.44.0 `ErasureService` reads and writes its operations, fences, locks and identity jobs through
the `ErasureStore` port. `PostgresErasureStore` is the production store, and `MemoryErasureStore` runs the
same erasure in a unit test. The SQL tables keep their columns. Migration 0004 replaces the function of
the `erasure_job_failed` trigger. Apply it before the new binary starts, and make sure the trigger exists.

## Apply migration 0004 first

Copy `rust/crates/baukit-erasure/migrations/0004_erasure_operation_requeue.sql` into your migrations after
the 0003 erasure migration. The crate exports it as `POSTGRES_OPERATION_REQUEUE_MIGRATION_SQL`, and the
auth template ships it as `0020_identity_erasure_operation_requeue.sql`. Use your next free number: a
platform product generated before 0.44 already has `0020_platform.sql`, and sqlx refuses two migrations
with one version. Leave `0020_platform.sql` and its path in `baukit.toml` as they are.

`ErasureStore::complete` now refuses a failed operation with `ErasureError::OperationFailed`. Before, a
requeued `identity.account.delete` job moved its operation from `failed` straight to `completed`. With
0004 the requeue returns the operation to `pending` in the same transaction as the job, and the worker
completes it from there. Without 0004 the requeued job deletes the provider account and then fails again.
The operation stays `failed`, and every later login of that subject gets 401 `profile_erased`.

0004 also returns operations to `pending` that are `failed` while their identity job is already pending
or running. An older binary keeps running against the migrated database.

Retain mode queues no identity jobs. Apply 0004 there too, so a later switch to delete mode starts with
the right trigger.

## Restore the trigger if you dropped it

The `erasure_job_failed` trigger is the only writer of a failed operation. Until 0.43 the identity worker
also wrote that state, so a product could drop the trigger. Now such a product keeps an operation
`pending` forever after its job fails. Check that the trigger exists:

```sql
SELECT tgname, tgenabled FROM pg_trigger
WHERE tgrelid = 'job_outbox'::regclass AND tgname = 'erasure_job_failed';
```

0003 and 0004 replace only the trigger's function. If the query returns no row, create the trigger in a
migration after 0004:

```sql
CREATE OR REPLACE TRIGGER erasure_job_failed AFTER UPDATE OF status ON job_outbox
    FOR EACH ROW EXECUTE FUNCTION erasure_job_failed();
```

If `tgenabled` is `D`, enable it with `ALTER TABLE job_outbox ENABLE TRIGGER erasure_job_failed`.

## Check your data before the upgrade

List the failed operations with the job behind each one:

```sql
SELECT operation.id, operation.created_at, job.id AS job_id, job.status, job.last_error
FROM erasure_operations AS operation
LEFT JOIN job_outbox AS job
    ON job.job_type = 'identity.account.delete'
    AND lower(job.payload->>'operationId') = operation.id::text
WHERE operation.state = 'failed'
ORDER BY operation.created_at;
```

- A row with job status `pending` or `running` needs nothing. The migration repairs it.
- A row with job status `failed` waits for an operator. Fix the cause in `last_error`, apply 0004 and
  requeue the job, as [the job guide](../guide/jobs.md#requeue-failed-jobs) describes.
- A row without a job has nothing to requeue, because something deleted the failed job. The upgrade does
  not change that: the subject stays locked out, as before. Check the provider account by hand, and
  build the job store with `retain_failed_kinds(&["identity.account.delete"])` so cleanup keeps the next
  one.

## Change your `ProductErasure`

`erase` takes the store's unit of work instead of a connection. `PgUnitOfWork::connection` returns the
connection of the erasure transaction, so your SQL does not change.

Before:

```rust
impl ProductErasure for ProfileErasure {
    async fn erase(&self, connection: &mut PgConnection, subject: &str) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM profiles WHERE subject = $1")
            .bind(subject)
            .execute(connection)
            .await?;
        Ok(())
    }
}
```

After:

```rust
impl ProductErasure for ProfileErasure {
    async fn erase(&self, work: &mut PgUnitOfWork, subject: &str) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM profiles WHERE subject = $1")
            .bind(subject)
            .execute(work.connection())
            .await?;
        Ok(())
    }
}
```

With several statements, take `let connection = work.connection();` once and pass `&mut *connection`.
A test that calls `erase` itself wraps its transaction with `PgUnitOfWork::new(pool.begin().await?)` and
commits `work.into_transaction()`.

`DataSubjectProduct` and the suite's erasure ports still take `&mut PgConnection`.

## Service types

| Old | New |
| --- | --- |
| `ErasureService<D, A = NoAuditEvents, C = SystemClock>` | `ErasureService<D, A = NoAuditEvents, S = PostgresErasureStore>` |
| `ErasureService<D, A, MyClock>` | `PostgresErasureService<D, A, MyClock>`, or `ErasureService<D, A, PostgresErasureStore<MyClock>>` |
| `IdentityDeletionHandler<D, C = SystemClock>` | `IdentityDeletionHandler<D, S = PostgresErasureStore>` |
| `trait ProductErasure` | `trait ProductErasure<U = PgUnitOfWork>` |
| `trait DynProductErasure` | `trait DynProductErasure<U = PgUnitOfWork>` |

`ErasureService<D>`, `ErasureService<D, A>` and `IdentityDeletionHandler<D>` mean the same as before.

`ErasureError` has the new variant `OperationFailed`. Add an arm if you match the enum without a wildcard.
The identity worker dead-letters a job that gets it.

## Test an erasure without PostgreSQL

Add `baukit-erasure` with the `test-support` feature to the dev-dependencies. Implement
`ProductErasure<MemoryUnitOfWork>` for your in-memory repositories and delete their rows in
`MemoryUnitOfWork::on_commit`, so a rolled back erasure keeps them. The auth template's
`backend/tests/profile_erasure.rs` runs one set of assertions on `MemoryErasureStore` and on PostgreSQL.
