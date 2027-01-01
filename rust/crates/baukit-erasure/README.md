# baukit-erasure

Erase product rows and choose whether to delete the identity provider account.
Pass an explicit `IdentityRetention` to `ErasureService::new`. The service is generic over
the `IdentityAccountDeleter` it holds; retain mode names `NoAccountDeleter`.

## Identity retention

Use `IdentityRetention::Retain` when several apps share one provider account,
such as a Clerk instance with satellite domains:

```rust
# use baukit_erasure::{
#     ErasureError, ErasureService, IdentityRetention, NoAccountDeleter, PostgresErasureStore,
# };
# fn example(
#     store: PostgresErasureStore,
# ) -> Result<ErasureService<NoAccountDeleter>, ErasureError> {
let service = ErasureService::new(store, IdentityRetention::<NoAccountDeleter>::Retain)?;
# Ok(service)
# }
```

This mode commits product erasure, a completed receipt with `completedAt`, and
the subject fence in one transaction. DELETE returns 200, and status lookup and
same-key replay return that completed receipt. No identity deletion job or
provider call runs. The provider account and sessions stay. The fence keeps the
old sessions from accessing this product. After completion, the same `sub` can
log in again and create a fresh, empty profile. Other apps keep their shared
account.

Use `IdentityRetention::Delete` when erasure should also delete the provider
account. Pass the deleter by value, or an `Arc` of it when the identity deletion
handler shares it. A deleter picked at runtime fits `Arc<dyn DynIdentityAccountDeleter>`:

```rust
# use std::{sync::Arc, time::Duration};
# use baukit_erasure::{
#     ClerkAccountDeleter, ErasureError, ErasureService, IdentityRetention, PostgresErasureStore,
# };
# fn example(
#     store: PostgresErasureStore,
#     deleter: Arc<ClerkAccountDeleter>,
# ) -> Result<ErasureService<Arc<ClerkAccountDeleter>>, ErasureError> {
let service = ErasureService::new(
    store,
    IdentityRetention::Delete {
        deleter,
        provider_id: "clerk".into(),
        inline_timeout: Duration::from_secs(3),
        max_attempts: 100,
    },
)?;
# Ok(service)
# }
```

`ErasureService::erase` calls the product's `ProductErasure` implementation on
the store's unit of work, writes a keyed receipt and fence, and enqueues
`identity.account.delete`. After commit it tries the provider once with a bounded
timeout. Keep `inline_timeout` short: the call holds a job row lock and one pool
connection. Its budget includes token acquisition and deletion. Inline failure
warnings contain the operation ID and error class without the subject.
Success returns a completed receipt; failure returns durable acceptance.

## Storage port

`ErasureService` drives the saga through the `ErasureStore` port. Its associated
`UnitOfWork` is the transaction that the receipt, fence, subject lock and job writes
share, and `ProductErasure::erase` gets it too. `PostgresErasureStore` uses
`PgUnitOfWork`, whose `connection()` is the sqlx transaction:

```rust
# use baukit_erasure::{PgUnitOfWork, ProductErasure};
struct Profiles;
impl ProductErasure for Profiles {
    async fn erase(&self, work: &mut PgUnitOfWork, subject: &str) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM profiles WHERE subject = $1")
            .bind(subject)
            .execute(work.connection())
            .await?;
        Ok(())
    }
}
```

An account with more than one login has more than one subject. `ProductErasure::further_subjects`
names the others, and the service fences them in the same unit of work, so no session of theirs
brings the profile back:

```rust
# use baukit_erasure::{PgUnitOfWork, ProductErasure};
# struct Profiles;
impl ProductErasure for Profiles {
#   async fn erase(&self, _work: &mut PgUnitOfWork, _subject: &str) -> Result<(), sqlx::Error> { Ok(()) }
    async fn further_subjects(
        &self,
        work: &mut PgUnitOfWork,
        subject: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar("SELECT linked_subject FROM linked_logins WHERE subject = $1")
            .bind(subject)
            .fetch_all(work.connection())
            .await
    }
    // fn erase
}
```

The service takes the locks on all subjects of an erasure in one call, in ascending order of the
lock id, before it locks any row. Two erasures that name each other's subject then run one after
the other and cannot deadlock. A transaction of the product's own that fences several subjects
keeps to that order with `PostgresErasureStore::lock_subjects`, called once with all of them, and
then calls `PostgresErasureStore::fence_subject` for each.

The `test-support` feature adds `MemoryErasureStore`, which stages writes in a
`MemoryUnitOfWork` and applies them at commit. A product's memory rows change in
`MemoryUnitOfWork::on_commit`. `tests/adapter_vs_fake.rs` runs generated streams of
erase requests, same-key replays, concurrent erases and identity jobs against both stores
and requires equal results and equal stored rows. The `MemoryErasureStore` docs list what
the fake does not model.

The store fails a pending operation in the transaction that fails its identity job, whether the
provider rejected the deletion, the attempts ran out, the payload was invalid or the last lease
expired. In PostgreSQL the `erasure_job_failed` trigger on `job_outbox` is the only writer of
that state, so it is required. A worker that dies before its failure is recorded leaves the
operation pending for the next attempt.

A failed operation is one that no job will retry, and `complete` refuses it with
`ErasureError::OperationFailed`. An operator repairs the cause and requeues the failed job
with `PostgresJobStore::requeue_failed`. The `erasure_job_failed` trigger returns the
operation to pending in the same transaction, so the next worker attempt can complete it.
`MemoryErasureStore::requeue_failed_at` does both in one step. Without migration 0004 the
operation stays failed and every requeued attempt fails again.

## Migrations

Copy `POSTGRES_MIGRATION_SQL` into product migrations after the `baukit-jobs`
migrations. Apply job migration 0004 before upgrading this crate. Copy
`POSTGRES_REONBOARDING_MIGRATION_SQL` after 0001 erasure. It adds
`erased_at TIMESTAMPTZ NOT NULL DEFAULT now()` to the fences.
The default backfills existing fences with the migration time. Subjects erased
before the upgrade can re-onboard with any login whose `auth_time` is after the
migration, once every erasure operation completes. Their pre-erasure sessions
stay fenced.

Copy `POSTGRES_OPERATION_ID_GUARD_MIGRATION_SQL` (0003) after 0002. It replaces
`erasure_job_failed()` so a job payload whose `operationId` is not a UUID no
longer aborts the job's failure update.

Copy `POSTGRES_OPERATION_REQUEUE_MIGRATION_SQL` (0004) after 0003. It replaces
`erasure_job_failed()` again, so requeueing a failed identity job returns its failed
operation to pending. A completed operation stays completed, and a retry that the runner
schedules changes nothing. The migration also returns failed operations to pending whose job
is already pending or running.

0003 and 0004 replace the trigger's function, not the trigger. Without the trigger an operation
stays pending after its job failed. Copy `POSTGRES_JOB_TRIGGER_MIGRATION_SQL` (0006) after 0005. It
creates the trigger when a product dropped it, and changes nothing otherwise.

Copy `POSTGRES_CANCELLED_JOB_MIGRATION_SQL` (0007) after 0006. It adds the trigger
`erasure_job_cancelled`: a cancelled identity job ends as `failed` with the error
`identity deletion job cancelled`, so its operation ends as `failed` too and
`requeue_failed` repairs both. The migration also repairs operations that a cancelled job
left pending. The worker logs such a job as `job failed` with `error_code=unclassified`, because the
error is a sentence and no code. If the cancelled job was already purged, the operation ends as `failed` and there
is no job to requeue.

Copy `POSTGRES_SUBJECT_KEY_INDEX_MIGRATION_SQL` (0008) and `POSTGRES_SUBJECT_KEYS_MIGRATION_SQL` (0009)
after 0007, and apply both before the new binaries start. A key hash is then unique for its subject, so a
key that another subject used erases like an unused one. 0008 builds an index concurrently and must run
outside a transaction. The binaries of the release before work on this schema and still answer 409 for a
key of another subject.

Re-erasure upserts the fence and sets `erased_at` again. An application role
with column privileges needs `GRANT UPDATE (erased_at) ON erasure_fences` in
addition to its existing fence privileges, or the second erasure of a subject
fails.

Copy `POSTGRES_HASH_KEYS_MIGRATION_SQL` (0005) after 0004 and after `0001_baukit_data_keys.sql`
of `baukit-credential-vault`. Each fence and operation then names the key that hashed it. The
migration fails while a row from before exists, because its fence would stop blocking. See
[managed data keys](../../../docs/migrations/managed-data-keys.md#erasure-fences). An application
role needs `DELETE` on `erasure_fences` and the privileges of the key tables.

## Hash keys

The store keeps subjects and idempotency keys as keyed hashes. The keys are the ring
`erasure_hashes` of [managed keys](../baukit-credential-vault/README.md#managed-keys), so the
configuration holds only the root key that wraps them.

```rust,no_run
use baukit_credential_vault::managed::{
    KeyChangeLog, ManagedKeyError, PassTime, PostgresKeyRingStep, RootKey,
};
use baukit_erasure::{ErasureHashKeys, PostgresErasureStore};

async fn store<L: KeyChangeLog<PostgresKeyRingStep>>(
    pool: sqlx::PgPool,
    root: RootKey,
    log: L,
) -> Result<PostgresErasureStore, ManagedKeyError> {
    let keys = ErasureHashKeys::new(pool.clone(), root)?;
    let rotation = keys.rotation(log)?;
    rotation.start(PassTime::StoreClock).await?;
    // Run `rotation.run` and `rotation.run_refresh` under the product's supervisor.
    Ok(PostgresErasureStore::new(pool, keys))
}
```

Every instance calls `start` before its first erasure, guarded write or fence check. Without a
key, or with a key that the root key does not open, these return `ErasureError::HashKeys`. They
never report a subject as not fenced.

A hash cannot move to another key, because the row does not hold its subject. So this ring
rotates only on request, with `ManagedKeys::request_rotation`, and three rules make that safe:

- A lookup reads the ring in its own transaction and searches the hashes under every key. A
  fence blocks on an instance whose cache predates the rotation.
- The advisory locks take an unkeyed digest, so instances with different keys wait for each
  other. One idempotency key stays one operation.
- A new erasure of a subject replaces its fence with one under the active key. Old operations
  keep their hash.

The rotation deletes an old key only when no fence and no operation names it, and a foreign key
refuses any other delete. Fences do not expire, so expect an old key to stay for years. This
crate deletes no fence and no operation. A product that purges them frees their key.

`PostgresErasureStore::subject_hashes` returns the hash of a subject under every key, for SQL of
your own. Compare with `subject_hash = ANY($1)`. The hashes are in the order of the key versions, and
nothing marks the one under the active key. The last one is not always it, because a rotation adds
the next key before that key is active.

## Identity deletion worker

In delete mode, register `IdentityDeletionHandler` with a `WorkerRunner`.
Permanent failures, exhausted attempts, timeouts and expired final leases mark
the operation failed. A 401 is retryable, because the provider refused the deletion
credential and said nothing about the account. A 403 is permanent.

`max_attempts` and the `WorkerConfig` delays decide how long an outage or a credential
rotation may last. With the default delays, 100 attempts end after about 3.8 hours on
average and after 7.6 hours at the latest. 12 attempts last 9 minutes on average.
While the provider's circuit is open, the worker defers the job by the circuit's remaining
time. The first `WorkerConfig::max_deferrals` deferrals, 100 by default, consume no attempt.
Each later one does, so an outage that outlasts both ends in a failed operation.

Alert on failed operations. Repair credentials or permissions, then rerun the job with
`PostgresJobStore::requeue_failed`, which also reopens the operation. Never delete failed identity
jobs through general retention cleanup. The fence remains active. Successful
completion deletes the job payload in the same transaction as the receipt update.

Run `ErasureService::probe_identity_provider` in a loop and record each result in a
`baukit_ops::BackgroundProbe`. It fails when the base URL or credentials are wrong,
before any erasure runs. Register `first_success()` as a gating readiness check, so a
process with a broken credential does not become ready, and `latest()` as a diagnostic
check, so a credential refused later does not take down processes that work.

## Fences and guarded writes

Call `reject_fenced_subject` after authentication for ordinary requests. Allow
status lookup and same-key DELETE replay without resolving a profile. Profile
resolution must call `PostgresErasureStore::guard_subject` inside its own insert
transaction to prevent races with erasure. Pass `principal.authenticated_at()`
to both checks and `ErasureService::erase`. `is_fenced(subject, authenticated_at)`
returns whether that session is rejected.

`reject_fenced_subject` and `is_fenced` take no lock, so an erase can commit between
the check and a later write. Open product writes with
`PostgresErasureStore::begin_guarded_write`, or wrap the request in
`with_write_fence(WriteFence::new(store, subject, authenticated_at), next)` and open
writes with `begin_fenced_write(&pool)`. Both hold the subject lock until commit.

Outside `with_write_fence`, `begin_fenced_write` fails with `ErasureError::NoWriteFence` before it runs a
statement. The scope belongs to the task, so this also happens in a future that the request hands to
`tokio::spawn`. It is a mistake in the wiring: the client gets 500 and the log has an error. Mount the route
inside the layer that opens the scope, or give the spawned future a scope of its own.

A job, a seed, a call from a peer server or a repository test has no account session. Run it in
`with_system_writes(future)`, where `begin_fenced_write` opens a plain transaction on `pool`:

```rust,ignore
with_system_writes(items.create(item)).await?;
```

For a worker, wrap its handler once: `WorkerRunner::new(store, Arc::new(SystemWrites::new(handler)), config)`.

Never wrap a session route in it. Inside `with_write_fence` it changes nothing, so a service that a request
calls keeps the fence. A job that writes for a person who may be erased uses `begin_guarded_write` with the
subject instead.

Commit one fenced write before the same request opens the next. A second one waits for the first,
and the request waits for itself until `lock_timeout`. baukit logs a warning when it sees that. The
consent store and the suite services open fenced writes of their own, so the rule covers calls to
them. `try_begin_fenced_write(&pool)` returns `None` instead of waiting, for a cache that can skip
its write. `lock_and_check_erased(connection, subject)` tells an event handler whether the subject
was ever erased and holds the subject lock until its transaction ends.
`lock_and_find_erased(connection, subjects, known_at)` does it for several subjects, locks them in
one order and tells whether the information is older than the erasure. A handler of hub events uses
it through `EventWriteGuard` of `baukit-suite`.

### Security events in the activity feed

With the feature `activity`, `FeedAuditEvents` records audit entries and copies the ones a user may see into the
feed of baukit-audit. Give it to every service that takes audit events, and open a scope for each request:

```rust,ignore
let events = FeedAuditEvents::new(PostgresAuditEvents::new(pool.clone(), tenant), PostgresActivityLog::new(pool));

let fence = WriteFence::new(store, subject, principal.authenticated_at());
with_security_feed(FeedScope::new(account_id, via, fence), next.run(request)).await
```

`via` comes from the authenticated caller, never from the request body. Only actions on the account of the
scope get a copy. Outside a scope there is only the audit entry. For support that opens the data of a user,
open the scope of that user around the call and give the fence the time the profile was created. The user then
sees that support opened the data. The first request of an OAuth client creates its grant during
authentication, so that check needs a scope too.

A copy takes the subject lock and checks the fence. After an erasure a late audit entry is still written, but
no copy, so the feed does not come back. `PostgresClientGrantStore` takes the lock before it changes a row and
refuses the change of an erased account. `record` opens a transaction of its own, so the rule above applies to
it: end an open fenced write first, or call `record_in` on its connection.

A transaction of your own that calls `record_in` takes the subject lock before it changes a row. Begin it with
`TransactionalAuditEvents::begin` or `begin_fenced_write`, also after `Caller::recheck`:

```rust,ignore
let mut transaction = events.begin(&pool).await?;
shares.insert(&mut transaction, &share).await?;
events.record_in(&mut transaction, action, now).await?;
transaction.commit().await?;
```

After a plain `pool.begin()` the write holds its row and waits for the lock, while an erasure holds the lock and
waits for the row. PostgreSQL ends one of them with 40P01.

The [privacy guide](../../../docs/guide/privacy.md) lists the baukit writes that check the fence and shows a job that does.

## Re-onboarding

A fenced subject is admitted only when its verified `auth_time` is present,
strictly later than `erased_at`, and every operation for that subject is
`completed`. Missing login times, equal or earlier times, pending operations,
and failed operations return 401 `profile_erased`. Unfenced subjects need no
login time. A new erasure key updates `erased_at` with the transaction's `now()`
and fences the re-onboarded session again. Earlier keys still return their stored
receipts and never erase the new profile.

Before external erasure notifications, call
`ErasureService::preflight(subject, authenticated_at, key)`. It validates the key
and subject, returns `ErasurePreflight::Replay(outcome)` for a stored receipt,
then checks the session fence. Notify only on `ErasurePreflight::Proceed`.
Preflight makes no writes and takes no locks. `erase` repeats every check under
its locks after notifications, so preflight does not reserve an erasure.

After `profile_erased`, shared SSO clients must force a fresh login with
`prompt=login`. Silent SSO and refresh keep the old `auth_time`. The auth-web and
auth-native adapters use `clearSession({ reason: 'profile_erased', erased })` to
request that fresh login. Never substitute `iat`, which changes on refresh.

Clerk session tokens have no `auth_time`, so a Retain-erased Clerk user stays
fenced until the product adds the claim through a Clerk JWT template. It must
be the time this session authenticated, as a numeric value unchanged on refresh.
Never use user-level values such as `{{user.last_sign_in_at}}`. A sign-in on
another device would advance the claim and admit an old pre-erasure session.
Baukit does not map another Clerk claim automatically. WorkOS also needs a JWT
template with the session's authentication time as `auth_time`; without it,
re-onboarding stays unavailable.

The database sets `erased_at`; the application never supplies that clock value.
Clock skew fails closed only when the provider clock is behind the database:
a fresh login may still appear too old. If the provider clock is ahead, a
pre-erasure session can appear newer than the fence and be admitted after
completion. The verifier's clock leeway bounds future claims against the app
clock, not against the database clock. Keep provider, app and database clocks
synchronized.

## Provider deleters

Every deleter implements `IdentityAccountDeleter`. The `keycloak` feature
exports `KeycloakAccountDeleter` and `KeycloakDeletionConfig`. The
`api-providers` feature exports `ClerkAccountDeleter`, `WorkOsAccountDeleter`
and their shared `ApiDeletionConfig`. Both features are on by default. A
deleter returns `IdentityDeletionError::Retryable` or `Permanent`, and its
errors never carry provider bodies, subjects or credentials. The Clerk and WorkOS API key is a
`LiveSecret`: each request uses its current value.

`KeycloakAccountDeleter` uses the backend confidential client's service account.
Grant `realm-management/manage-users`, which allows more than deletion because
Keycloak has no delete-only role. `KeycloakDeletionConfig::client_auth` sets how that client
authenticates; see "OAuth client authentication" in the `baukit-auth` README. `none` is refused. The
probe fails with `Permanent` when the realm's discovery document does not list the method, so a service
that uses the probe for readiness stays unready. The deleter uses HTTPS, bounded timeouts, no proxy and
no redirects. Set `allow_local_http` only in local development.

## Decision kernel

`baukit_erasure::kernel` holds the dependency-free decisions that the adapters,
tests and proofs share: `deletion_status_outcome` classifies a provider's
answer, `is_well_formed_subject` checks a subject, and `fence_rejects` decides
whether a fence rejects a session.

## Trace validation

With the `trace-validation` feature the store writes the ErasureSaga trace (`models/ErasureSaga`) into
`baukit_trace_events`. Attach an `ErasureTrace::from_env("<process>")` with
`PostgresErasureStore::with_trace` in every process that erases, runs the identity worker or makes guarded
writes, and set `BAUKIT_TRACE_DIR`. A sign-in logs `Login` through baukit-auth's
`SessionTrace::with_subject_logins`. Each line carries the subject in `args.subject`, so
`baukit models trace --collect` checks every account on its own. Retain mode writes nothing, because the
model covers delete mode only.

A custom `IdentityAccountDeleter` should classify the provider's answer with `observe_deletion_status`
rather than `kernel::deletion_status_outcome`. Both return the same result, but only the first tells the
trace which answer the provider gave. Without the feature the trace types are empty and every call is a
no-op.

## Runtime assertions

Completing an operation checks properties of `models/ErasureSaga` with `baukit-trace` assertions. The worker and the inline attempt check that the provider answered deleted or missing account (`erasure.saga.completed_means_erased`), and the store checks that the stored response is completed for the same operation (`erasure.saga.steps_forward`). A failed `always!` increments `baukit_assertion_failures_total` and logs an error, and the call goes on as before. Tests call `baukit_test::assertions::check()` to fail on it.

## See also

See the [privacy guide](../../../docs/guide/privacy.md) for setup in a product, and [the erasure contract](../../../docs/platform/product-profile-erasure-contract.md)
for HTTP responses and the product deletion inventory.

## Metrics

`erasure_steps_total{step,outcome}` counts each saga step: `product_erase`
(`ErasureService::erase`), `operator_fence`
(`fence_as_operator_in_transaction`), `identity_inline` (the provider call
after the commit) and `identity_job` (`IdentityDeletionHandler`). Outcomes are
`success`, `retry` and `failure`. Each step runs in an `erasure step` span and
logs one line with `step` and `outcome`, never the subject. The first
`PostgresErasureStore` built in a process registers every pair at zero.
