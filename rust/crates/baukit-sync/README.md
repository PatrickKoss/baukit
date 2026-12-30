# baukit-sync

`baukit-sync` allocates per-owner revision numbers for incremental sync, purges old tombstones
behind a per-owner horizon, documents the column convention a syncable table follows, and supplies
a hybrid logical clock shared with `@baukit/sync-client`.

It is deliberately not a sync engine. Wire payloads, conflict resolution, batching, and the pull
endpoint stay product-owned, as
[the offline readiness contract](../../../docs/platform/offline-readiness-contract.md) says they
should. The clock orders timestamps. It does not choose which record wins.

## Features

| Feature | Adds | Dependencies |
|---|---|---|
| none | `hlc`, the `horizon` cursor rule and wire constants, and the reference SQL constants | `serde`, `thiserror` |
| `sqlx-postgres` | `next_revision`, `ensure_owner`, `current_revision`, `current_revision_for_update`, and the `purge` module | SQLx 0.9 with PostgreSQL, `jiff`, `jiff-sqlx`, `uuid` |
| `trace-validation` | `trace::SyncTrace` writes `models/SyncPull` trace lines to `BAUKIT_TRACE_DIR` (see `models/SyncPull/README.md`). `commit_write` commits and logs a write with one revision, `commit_writes` one with several. Without it `SyncTrace` only runs the steps it wraps | `sqlx-postgres`, `baukit-trace` |

A backend that allocates revisions or purges tombstones enables the feature:

```toml
baukit-sync = { version = "0.54", features = ["sqlx-postgres"] }
```

A crate that only needs the clock uses the plain dependency and pulls in no database driver.

## Hybrid logical clock

`hlc::HybridLogicalClock` produces timestamps that remain ordered when its injected physical clock
stalls or moves backward. Callers provide the device ID and physical clock. Callers also load and
save `HybridLogicalClockState`, so the module has no database, device-identity, or random-number
dependency.

```rust
use baukit_sync::hlc::{HybridLogicalClock, HybridLogicalClockState};

let restored: Option<HybridLogicalClockState> = None;
let mut clock = HybridLogicalClock::open("device-a", || 1_700_000_000_123, restored)?;
let local_timestamp = clock.now()?;
let after_remote = clock.observe(local_timestamp.get())?;
let state_to_persist = clock.snapshot();
# assert!(after_remote > local_timestamp);
# let _ = state_to_persist;
# Ok::<(), baukit_sync::hlc::HlcError>(())
```

The encoding is `wall_time_ms * 1000 + counter + 1`. `@baukit/sync-client/hlc` uses the same
encoding. The added one reserves zero as invalid. `HlcTimestamp` holds a valid value, and its order is the
order of the timestamps. A counter that reaches 1,000 moves the wall component forward by one
millisecond and resets the counter to zero.

Encoded values cannot exceed JavaScript's maximum safe integer, `9_007_199_254_740_991`. The last
valid value decodes to wall time `9_007_199_254_740` and counter `990`. A later `now` or `observe`
call returns `HlcError::ExceedsSafeInteger` without changing state.

`open` accepts only state whose device ID matches and whose components encode successfully. It
starts at wall time zero without state, and at the current physical time when the state is corrupt or
foreign. Persistence read and write failures remain the caller's errors because persistence stays outside this module.

### Timestamps of a push

A client whose clock is a year ahead would win every later last-writer-wins comparison. The field of a
push request is therefore a `ClientTimestamp`, which deserializes from the integer and has no accessor.
`accept` checks it against the server clock and returns the `HlcTimestamp` that the merge and the store
take. Keep `HlcTimestamp` as the type in the domain model and in the port of the store, so an unchecked
value does not compile there.

```rust
use baukit_sync::hlc::{ClientTimestamp, DEFAULT_MAX_DRIFT_MS, HlcError, HlcTimestamp, encode};

#[derive(Debug, PartialEq)]
enum Outcome {
    Accepted(HlcTimestamp),
    Rejected { code: &'static str },
}

fn check_row(hlc: ClientTimestamp, server_now_ms: i64) -> Result<Outcome, HlcError> {
    match hlc.accept(server_now_ms, DEFAULT_MAX_DRIFT_MS) {
        Ok(hlc) => Ok(Outcome::Accepted(hlc)),
        Err(error @ (HlcError::RemoteTooFarAhead | HlcError::InvalidTimestamp)) => {
            Ok(Outcome::Rejected { code: error.code() })
        }
        Err(server_fault) => Err(server_fault),
    }
}

let now_ms = 1_700_000_000_000;
let in_two_days = encode(now_ms + 2 * DEFAULT_MAX_DRIFT_MS, 0)?;
assert_eq!(
    check_row(in_two_days.into(), now_ms)?,
    Outcome::Rejected { code: "remote_too_far_ahead" }
);
# Ok::<(), HlcError>(())
```

Refuse the row, not the request. The client keeps every row of a push that answers 4xx and sends it again on
its next run, so one bad row would block the whole batch. A rejected outcome settles the row on the client.
The [`@baukit/sync-client` README](../../../typescript/packages/sync-client/README.md#a-refused-timestamp)
says how the client repairs it.

`HlcTimestamp::from_stored` reads a value the server stored earlier and checks only its range. Never call it on
a value from a request. With the `sqlx-postgres` feature, `HlcTimestamp` binds to and reads from a `BIGINT`
column, so an adapter rarely needs the call. A utoipa schema names the integer with
`#[schema(value_type = i64)]` on the field.

### Clock migration

A product with its own clock of the same encoding can switch to `baukit_sync::hlc` without a data
migration. Stored integer timestamps and camel-case serialized state stay valid. The server
compare-and-swap loop, last-writer-wins merge and device tie-break stay in the product.

## Why revisions use a counter

A client pulls by asking for everything above the revision it last saw. That only works if the
ordering is total and gap-free from the client's point of view, which wall-clock timestamps are
not: two rows written in the same millisecond are indistinguishable, and clock adjustments can
move a row backwards past a cursor the client already passed. A per-owner counter gives a strict
order with no ties.

The counter is per owner rather than global so that one busy account cannot inflate every other
account's cursor, and so two owners' writes never contend on the same row.

## Allocating a revision

Call `next_revision` inside the transaction that writes the row, and stamp the returned value onto
that row:

```rust,no_run
# async fn example(pool: &sqlx::PgPool, owner_id: uuid::Uuid, id: uuid::Uuid) -> Result<(), sqlx::Error> {
let mut transaction = pool.begin().await?;
let revision = baukit_sync::next_revision(&mut transaction, owner_id).await?;
sqlx::query(
    "UPDATE product_records
     SET revision = $1, updated_at = GREATEST(now(), product_records.updated_at + interval '1 millisecond')
     WHERE owner_id = $2 AND id = $3",
)
    .bind(revision)
    .bind(owner_id)
    .bind(id)
    .execute(&mut *transaction)
    .await?;
transaction.commit().await?;
# Ok(())
# }
```

`UPDATE ... RETURNING` holds a row lock for the rest of the transaction, so concurrent writers for
one owner serialize and each receives a distinct, increasing value. A rollback discards the
allocation along with the row write, which is the point of taking the caller's transaction rather
than a pool: a revision is never handed out for a write that did not land.

`next_revision` and `current_revision_for_update` take a `&mut PgConnection`. A `&mut transaction` works as
it is, and a port that lends its caller only the connection can call them too. That connection must be
inside a transaction, because without one the lock ends with the statement.

`ensure_owner` creates the counter row and is safe to call more than once. `current_revision`
reads the counter without advancing it, for answering "how far could a pull go".
`current_revision_for_update` takes a row lock for read-dependent writes that must exclude another
revision allocation until the caller's transaction finishes.

## Schema

Copy [`migrations/0001_baukit_sync.sql`](migrations/0001_baukit_sync.sql) into the product's own
ordered migrations, and set `owner_id`'s foreign key to the product's owner table. The crate never
runs migrations at startup.

If an existing `sync_revisions` table uses `user_id`, copy
[`postgres_rename_user_id_to_owner_id.sql`](postgres_rename_user_id_to_owner_id.sql)
instead. It is a one-shot migration for the old shape. It renames the column and conventional
foreign-key constraint, preserves the foreign key and its delete action, and adds the
`last_revision >= 0` check.

Every syncable table carries the same five columns:

| Column | Purpose |
|---|---|
| `id` | Client-generated UUID, unique per owner, so a row can be written offline before the server sees it. |
| `owner_id` | The partition a pull is scoped to. |
| `updated_at` | Last-writer-wins input, if the product resolves conflicts that way. |
| `deleted_at` | Tombstone, set to the server's `now()`. A deletion must stay pullable, so rows are marked, never removed. |
| `revision` | The value `next_revision` allocated for the write that produced this row state. |

Each such table also needs `CREATE INDEX <table>_sync_idx ON <table> (owner_id, revision)`, which
turns an incremental pull into a range scan instead of a sort over the owner's whole history.

Deleting a row outright instead of setting `deleted_at` is the bug this convention exists to
prevent: the row simply stops appearing in pulls, and every client that already has it keeps it
forever.

### Keep the owner in the key

A client generates `id`, so two owners can send the same one, by accident or on purpose. Key the
table by `PRIMARY KEY (owner_id, id)`. With a global `id` key, a push of an ID that another account
uses either overwrites that account's row or fails, and the failure tells the caller that the ID
exists. `baukit check data-inventory` refuses such a key. Put the owner in the conflict target and in
the update's `WHERE`:

```sql
INSERT INTO product_records (owner_id, id, deleted_at, revision)
VALUES ($1, $2, CASE WHEN $3 THEN now() END, $4)
ON CONFLICT (owner_id, id) DO UPDATE
SET deleted_at = EXCLUDED.deleted_at, revision = EXCLUDED.revision,
    updated_at = GREATEST(now(), product_records.updated_at + interval '1 millisecond')
WHERE product_records.owner_id = EXCLUDED.owner_id;
```

`$3` is a boolean: whether the push deletes the row. The [purge](#purging) goes by `deleted_at`, so never
store the time that the client sent there.

The reference migration's comment still shows `id UUID PRIMARY KEY`. It stays unchanged because
products have applied it and SQLx checksums applied migrations; follow this section instead.

## Tombstone purge horizons

Tombstones cannot stay forever, but deleting one breaks every client whose cursor is still below
it: that client would never learn about the deletion. The fix in
[section 4 of the offline readiness contract](../../../docs/platform/offline-readiness-contract.md)
is a per-owner purge horizon, the greatest revision of any tombstone purged for that owner. A pull
cursor above zero and below the horizon gets `resync_required`, and the client rebuilds from zero.

One push can stamp several tombstones with one revision, and a page can end between them. A
`(revision, id)` cursor inside the horizon's revision is therefore below the horizon too, because the
purge may have removed a tombstone with a higher id. Only a cursor past the whole revision, as
`PullCursor::after_revision(n)` and `window.drained_cursor()` are, is up to date at `n`.

The rebuild is a resync pass, and most of its pages end below the horizon. A pull page whose next
cursor is still below the horizon returns `horizonRevision` (`PASS_HORIZON_FIELD`), and the client
sends that value back with the cursor. `open_pull_window` accepts a cursor below the horizon while the
owner's horizon still equals the value sent. A purge that raised the horizon during the pass answers
`resync_required` again, because it may have removed a tombstone the pass had not reached yet.
Without the field, an owner with more than one page of rows below the horizon could never finish a
rebuild.

Copy [`migrations/0002_baukit_sync_purge_horizons.sql`](migrations/0002_baukit_sync_purge_horizons.sql)
after the revision migration. It creates `sync_purge_horizons (owner_id, horizon_revision,
updated_at)`. The table name is fixed, like `sync_revisions`. Its foreign key to `sync_revisions`
cascades, so erasing an owner's counter also removes the horizon.

Deleting an owner's `sync_revisions` row restarts its counter at zero if the owner comes back.
`open_pull_window` answers a cursor above the current counter with `resync_required`, so a client
holding a pre-erasure cursor rebuilds instead of pulling nothing. That only helps until new writes
pass the old cursor. If an owner id can come back, erase its rows but keep the counter: in one
transaction delete the rows, allocate one more revision with `next_revision`, and raise the owner's
`sync_purge_horizons` row to it. Every older cursor then gets `resync_required`.

### Purging

The product supplies one `TombstoneTable` per syncable table. The selector binds the cutoff as `$1`
and the batch limit as `$2`, returns `id`, `owner_id`, and `revision`, and locks its rows with
`FOR UPDATE SKIP LOCKED`. The delete binds the selected ids as `$1` and their owners as `$2`, in the same order, and must
delete exactly those `(owner_id, id)` pairs. The time it compares with the cutoff must come from the
server. With a time from the client, a deletion from a device that was offline longer than the
retention is purged at once, and a deletion from a clock that runs ahead stays. A product that shows
the client's time to users keeps it in a
[second column](../../../docs/migrations/sync-pull-window.md#purge-by-the-time-of-the-server). A child table joins its parent
for `owner_id`, and a parent selector skips rows that still have children:

```rust
use baukit_sync::purge::TombstoneTable;

const LIST_ITEMS: TombstoneTable = TombstoneTable::new(
    "list_items",
    "SELECT item.id, list.owner_id, item.revision
     FROM list_items item JOIN lists list ON list.id = item.list_id
     WHERE item.deleted_at < $1
     ORDER BY item.deleted_at, item.id LIMIT $2
     FOR UPDATE OF item SKIP LOCKED",
    "DELETE FROM list_items item USING lists list, UNNEST($1::uuid[], $2::uuid[]) AS purged (id, owner_id)
     WHERE item.id = purged.id AND list.id = item.list_id AND list.owner_id = purged.owner_id",
);

const LISTS: TombstoneTable = TombstoneTable::new(
    "lists",
    "SELECT list.id, list.owner_id, list.revision FROM lists list
     WHERE list.deleted_at < $1
       AND NOT EXISTS (SELECT 1 FROM list_items item WHERE item.list_id = list.id)
     ORDER BY list.deleted_at, list.id LIMIT $2
     FOR UPDATE SKIP LOCKED",
    "DELETE FROM lists record USING UNNEST($1::uuid[], $2::uuid[]) AS purged (id, owner_id)
     WHERE record.id = purged.id AND record.owner_id = purged.owner_id",
);

const PURGE_ORDER: [TombstoneTable; 2] = [LIST_ITEMS, LISTS];
```

The same goes for every other synced row that points to the one you purge, also without a foreign key
on the server. If a synced table `reminders` has a `list_id`, the selector of `lists` needs a second
condition:

```sql
AND NOT EXISTS (SELECT 1 FROM reminders reminder
                WHERE reminder.owner_id = list.owner_id AND reminder.list_id = list.id)
```

Without it the purge removes the list and leaves the reminder. A device that starts from zero then gets
a reminder whose list never comes.

`purge_tombstones(pool, &PURGE_ORDER, cutoff, limit)` drains the tables in slice order. Each batch
is one transaction that deletes at most `limit` rows and raises each affected owner's horizon to
the greatest revision it removed. The upsert only raises a horizon; a batch of older tombstones
leaves it unchanged. `purge_tombstone_batch` runs one batch inside a transaction the caller owns,
for products that want their own loop. A selector that returns more rows than the limit fails with
`PurgeError::BatchLimitExceeded` before anything is deleted.

A batch never waits for a lock. After selecting candidates it takes `FOR UPDATE SKIP LOCKED` on each
owner's `sync_revisions` row. An owner in the middle of a write, a pull, or another purge is skipped,
and its tombstones stay locked only until the batch commits. The next batch or the next run picks
them up. A drain stops when a batch comes back short or deletes nothing.

Retention periods, table lists, delete order, and scheduling stay in the product. A recurring purge
fits the `baukit-jobs` fixed-slot pattern. Derive the cutoff from the slot, not the wall clock, so
a retried attempt purges exactly what the first attempt would have:

```rust,no_run
use std::{num::NonZeroU32, time::Duration};

use baukit_jobs::{FixedUtcInterval, FixedUtcSlot};
use baukit_sync::purge::{PurgedTable, TombstoneTable, purge_tombstones};
use jiff::{SignedDuration, Timestamp};

const RECORDS: TombstoneTable = TombstoneTable::new(
    "product_records",
    "SELECT id, owner_id, revision FROM product_records
     WHERE deleted_at < $1 ORDER BY deleted_at, id LIMIT $2
     FOR UPDATE SKIP LOCKED",
    "DELETE FROM product_records record USING UNNEST($1::uuid[], $2::uuid[]) AS purged (id, owner_id)
     WHERE record.id = purged.id AND record.owner_id = purged.owner_id",
);
const TOMBSTONE_RETENTION: SignedDuration = SignedDuration::from_hours(30 * 24);
const PURGE_BATCH: NonZeroU32 = NonZeroU32::new(1_000).expect("batch size is not zero");
const PURGE_INTERVAL: Duration = Duration::from_secs(60 * 60);

async fn purge_slot(
    pool: &sqlx::PgPool,
    slot: FixedUtcSlot,
) -> Result<(Vec<PurgedTable>, FixedUtcSlot), Box<dyn std::error::Error>> {
    let cutoff = slot.starts_at() - TOMBSTONE_RETENTION;
    let report = purge_tombstones(pool, &[RECORDS], cutoff, PURGE_BATCH).await?;
    let next = FixedUtcInterval::new(PURGE_INTERVAL)?.next_slot(slot, Timestamp::now())?;
    Ok((report, next))
}
```

Enqueue `next` with `next.identifier()` as the idempotency key and `next.starts_at()` as
`run_after`, as the `baukit-jobs` README describes, before completing the current job.

### Guarding pulls

Call `open_pull_window` first in the pull transaction, then read rows in that same transaction. It
takes `FOR KEY SHARE` on the owner's counter row, which does not block `next_revision`, but keeps a
purge for that owner from committing until the pull ends. Without that lock a purge can commit
between the horizon check and the row reads, and the pull silently drops a deletion.

The lock does block `current_revision_for_update` and every other `FOR UPDATE` on that row, so a push of
the same owner that uses one waits for the pull to commit. Read everything and commit before you answer
the client, or a slow device holds up the owner's other devices. Never await such a push while the window
is open. Each would wait for the other, and PostgreSQL sees no deadlock.

The window also carries `hi`, the owner's committed counter when the pull started. Every table query
filters `revision <= hi` and pages with a `(revision, id)` cursor. Both matter:

- One push can stamp the same revision on several rows. With a revision-only cursor and a page that
  ends inside that revision, `revision > cursor` skips the rest of it forever.
- Under READ COMMITTED each statement sees a fresh snapshot. Without `hi`, a writer that commits
  between two table reads can make the client store a cursor past a row it never saw.
- Each table query has its own `LIMIT`. If `product_records` returns rows up to revision 9 and
  `product_tags` fills its limit at revision 5, a cursor of 9 skips tags 6 to 9.

`merge_pull_page` handles the last case. It ends the page at the lowest last row among tables that
filled their limit, drops rows above it, and sets `more`. Once no table fills its limit it returns
`window.drained_cursor()`. Return `window.pass_horizon(&page.next)` as `horizonRevision` next to
the cursor, and read it back from the next request. `PullCursor::after_revision(n)` converts a
stored revision-only cursor.

```rust
use std::collections::BTreeMap;

use axum::http::StatusCode;
use baukit_http::ApiError;
use baukit_sync::horizon::{HORIZON_REVISION_DETAIL, PullCursorError, RESYNC_REQUIRED_CODE};
use std::num::NonZeroUsize;

use baukit_sync::pull::{MergedPullPage, PullCursor, merge_pull_page, open_pull_window};
use baukit_sync::purge::PullGuardError;

const PAGE_SIZE: NonZeroUsize = NonZeroUsize::MIN.saturating_add(99);
const TABLES: [&str; 2] = ["product_records", "product_tags"];

type Row = (i64, uuid::Uuid);

async fn pull_page(
    pool: &sqlx::PgPool,
    owner_id: uuid::Uuid,
    after: PullCursor,
    pass_horizon: Option<i64>,
) -> Result<(MergedPullPage<Row>, Option<i64>), ApiError> {
    let mut transaction = pool.begin().await.map_err(ApiError::internal)?;
    let window = open_pull_window(&mut transaction, owner_id, after, pass_horizon)
        .await
        .map_err(pull_guard_error)?;
    let mut tables = Vec::new();
    for table in TABLES {
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT revision, id FROM {table}
             WHERE owner_id = $1 AND revision <= $2 AND (revision, id) > ($3, $4)
             ORDER BY revision, id LIMIT $5"
        )))
        .bind(owner_id)
        .bind(window.hi)
        .bind(window.after.revision)
        .bind(window.after.id)
        .bind(i64::try_from(PAGE_SIZE.get()).map_err(ApiError::internal)?)
        .fetch_all(&mut *transaction)
        .await
        .map_err(ApiError::internal)?;
        tables.push(rows);
    }
    transaction.commit().await.map_err(ApiError::internal)?;
    let page = merge_pull_page(&window, tables, PAGE_SIZE, |&(revision, id)| {
        PullCursor::after_row(revision, id)
    });
    let horizon_revision = window.pass_horizon(&page.next);
    Ok((page, horizon_revision))
}

fn pull_guard_error(error: PullGuardError) -> ApiError {
    match error {
        PullGuardError::Cursor(PullCursorError::ResyncRequired { horizon_revision }) => {
            ApiError::new(StatusCode::CONFLICT, RESYNC_REQUIRED_CODE, "Pull again from revision 0")
                .with_details(BTreeMap::from([(
                    HORIZON_REVISION_DETAIL.to_owned(),
                    horizon_revision.into(),
                )]))
        }
        PullGuardError::Cursor(_) => ApiError::validation_field("sinceRevision", "must not be negative"),
        other => ApiError::internal(other),
    }
}
```

`RESYNC_REQUIRED_STATUS` is 409, the same status as `StatusCode::CONFLICT`.
`check_pass_position(cursor.position(), horizon, pass_horizon)` is the same rule without a database,
for products that load the horizon another way, and `page_pass_horizon_at` is the rule for the page's
answer. `check_pass_cursor`, `check_pull_cursor` and `page_pass_horizon` take a bare revision and
treat it as past the whole revision, so use them only with a revision-only cursor. Cursor zero is
always accepted.

The response carries only the code and the horizon. Owner IDs, table names, and deleted row data
stay out of it.

### Conformance

`baukit_test::check_purge_horizon_conformance` runs the server side of the contract against a
product adapter: horizon monotonicity, batch bounds, a purge that races an open pull, cursors at
and below the horizon, owner isolation, and erasure. This crate's own tests run it against the
helpers above, and against a pull that reads the horizon outside its transaction to show that the
race case catches it.

## Testing

The integration tests need Docker and are `#[ignore]`d by default:

```bash
cargo test --manifest-path rust/Cargo.toml -p baukit-sync -- --include-ignored
```

They cover monotonic allocation, isolation between owners, rollback returning a revision,
concurrent writers never sharing one, a tombstoned row pulling back in revision order, and the
purge-horizon conformance, table ordering, batch limits, skipped busy owners, and the pull guard.

## Runtime assertions

`HybridLogicalClock` checks that each step moves past the previous one (`sync.hlc.never_back`), and `merge_pull_page` checks that the next cursor is not below the window's cursor (`sync.pull.cursor_never_regresses`). A failed `always!` increments `baukit_assertion_failures_total` and logs an error, and the call goes on as before. Tests call `baukit_test::assertions::check()` to fail on it.

## Metrics

`merge_pull_page` adds the rows of each page to `sync_pull_rows_total`, and
`open_pull_window` runs in a `sync pull` span. The push endpoint is product
code, so it reports each mutation itself. The crate has no type every product
builds, so call `describe` once at startup to register the families at zero:

```rust
use baukit_sync::metrics::{PushOutcome, SyncTable, describe, record_push_mutation};

const NOTES: SyncTable = SyncTable::new("notes");

describe();
record_push_mutation(NOTES, PushOutcome::Applied);
record_push_mutation(NOTES, PushOutcome::Conflict);
```

A conflict also counts in `sync_conflicts_total{table}` and logs a
`sync push conflict` line. `SyncTable::new` takes a `&'static str`, so the
table label is a name fixed in code, never one read from the request. Section 2.12 of
`docs/platform/telemetry-spec.md` lists the families.
