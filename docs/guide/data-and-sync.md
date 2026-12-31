# Add offline sync to a product

At the end of this page your backend stamps every write to a syncable table with a per-owner
revision, serves incremental pulls that never skip a row, purges old tombstones without breaking
clients, and your web or mobile client runs a sync loop against it from a local store partitioned
by account. It is for product developers adding offline support. No template generates sync, so
you assemble it from `baukit-sync`, `@baukit/sync-client` and `@baukit/data-contracts`. The
snippets below come from their READMEs. The Rust ones are doctests, and the crate's integration
tests in `rust/crates/baukit-sync/tests/` run the same calls against PostgreSQL.

Baukit gives you the mechanics. The wire payloads, endpoint paths, conflict rules and the sync
engine stay in the product. The [offline readiness contract](../platform/offline-readiness-contract.md)
says what a product may claim to the user about sync state.

## 1. Add the server pieces

Enable the database feature on the backend crate that writes syncable rows:

```toml
baukit-sync = { version = "0.32", features = ["sqlx-postgres"] }
```

Take the version from the backend's other baukit pins. A crate that needs only the hybrid logical
clock uses the plain dependency and pulls in no database driver.

Copy the reference migrations into the product's own ordered migrations. The crate never runs them:

- `rust/crates/baukit-sync/migrations/0001_baukit_sync.sql` creates `sync_revisions`. Point its
  `owner_id` foreign key at your owner table.
- `rust/crates/baukit-sync/migrations/0002_baukit_sync_purge_horizons.sql` creates
  `sync_purge_horizons`. Add it if you will ever purge tombstones.

Call `baukit_sync::ensure_owner` when you create an owner, so the counter row exists. It is safe
to call more than once.

## 2. Shape each syncable table

The generated `items` table follows these rules: migration `0001_create_items.sql` has the
columns, key and index, the postgres adapter takes each revision from `next_revision` in the
write's transaction, and `GET /sync/items` serves pulls through `open_pull_window`. Copy that code
for a new syncable table. Every syncable table has five columns:

| Column | Type | Purpose |
|---|---|---|
| `id` | `UUID NOT NULL` | Client-generated, so a row exists offline first. |
| `owner_id` | `UUID NOT NULL` | The partition a pull reads. |
| `updated_at` | `TIMESTAMPTZ NOT NULL DEFAULT now()` | Input for last-writer-wins, if you use it. |
| `deleted_at` | `TIMESTAMPTZ` | Tombstone, set to the server's `now()`. Null means live. |
| `revision` | `BIGINT NOT NULL` | The value `next_revision` allocated for this row state. |

Key the table `PRIMARY KEY (owner_id, id)` and add `CREATE INDEX <table>_sync_idx ON <table>
(owner_id, revision)`. Clients choose ids, so a bare `id` key lets one owner overwrite another
owner's row, or learn from the conflict that the id exists. `baukit check data-inventory` fails on a
unique key of a synced table without the owner, unless
[`data-inventory.global-keys`](check-settings.md#data-inventory) gives a reason. The owner column
may also be called `user_id`. In a table with both columns, the check takes `owner_id`. A reference
to another synced table holds the owner too, `FOREIGN KEY (owner_id, parent_id) REFERENCES parent
(owner_id, id)`, because a key on `parent_id` alone accepts the row of another owner and so shows
that it exists. Upserts use `ON CONFLICT (owner_id, id)`. Updates and tombstones put `owner_id` in
the `WHERE`.

If clients compare `updated_at`, every update, upsert and tombstone must raise it above the row's old
time, or a client with a pending edit skips the row. `now()` alone does not: the server's clock can go
back. The statements below take `GREATEST(now(), <table>.updated_at + interval '1 millisecond')`.
PostgreSQL stores microseconds, but a JavaScript `Date` keeps milliseconds, so a smaller step can look
like the same time to the client.

Never `DELETE` a syncable row. Set `deleted_at` and allocate a new revision. A hard delete drops
the row from pulls, so clients that hold it keep it forever.

A deletion in a sync push carries only what identifies the entry. Do not include values of the
deleted entry, because the tombstone stays in the table with `owner_id`, `id`, `deleted_at`,
`updated_at` and `revision` until a purge removes it.

A batch delete binds the owner and tombstones `(owner_id, id)` pairs, so ids the caller does not
own match nothing:

```sql
UPDATE product_records
SET deleted_at = now(), revision = $1,
    updated_at = GREATEST(now(), product_records.updated_at + interval '1 millisecond')
WHERE owner_id = $2 AND id = ANY($3) AND deleted_at IS NULL
```

If an existing counter table still uses `user_id`, copy baukit-sync's
`POSTGRES_RENAME_USER_ID_TO_OWNER_ID_SQL` as a one-shot product migration. It keeps the foreign
key and its delete action, renames the conventional constraint, and adds the
`last_revision >= 0` check.

## 3. Stamp each write with a revision

Call `next_revision` inside the transaction that writes the row. From the
[baukit-sync README](../../rust/crates/baukit-sync/README.md#allocating-a-revision):

```rust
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
```

The counter row lock serializes writers for one owner, so each gets a distinct, increasing value.
A rollback returns the revision along with the write. Allocating from the pool instead of the
transaction leaves gaps and can hand one revision to two writers.

One push can stamp the same revision on several rows. The pull below handles that.

### Make the push replay-safe

A client that loses the response to a push sends it again. Give push routes an `Idempotency-Key`
and store the first result in the same transaction as the effect. `baukit_http::IdempotencyKeyRule`
parses the header, `baukit_http::PostgresIdempotencyReceipts` stores the result,
`baukit_test::check_replay_safe_mutation_conformance` tests the storage path, and the [replay-safe mutations contract](../platform/replay-safe-mutations.md) has the protocol.
`baukit_test::assert_same_key_race` sends one keyed request twice and lets the second commit between the
lookup and the write of the first.
A product can keep a replay table of its own that follows the contract.

### Cap live rows

If a table has a per-owner or per-parent cap, a `COUNT(*)` before the insert races under READ
COMMITTED. Follow the [live-row caps recipe](../platform/live-row-caps.md) and test it with
`baukit_test::check_postgres_live_row_cap_conformance`. The
[resource budget contract](../platform/resource-budgets-contract.md) lists the other limits every
write path declares.

## 4. Serve the pull

A pull runs in one transaction:

1. `baukit_sync::pull::open_pull_window(&mut transaction, owner_id, after, pass_horizon)` checks
   the cursor against the purge horizon and returns a window with `hi`, the owner's counter at the
   start. `pass_horizon` is the `horizonRevision` the client sent back from its previous page.
   It takes `FOR KEY SHARE` on the counter row. Writers are not blocked, but a purge for that
   owner waits until the pull commits.
2. Each table query filters `owner_id = $1 AND revision <= hi AND (revision, id) > cursor`,
   ordered by `(revision, id)`, with its own `LIMIT`.
3. `merge_pull_page` combines the per-table pages. It ends the page at the lowest last row among
   tables that filled their limit, drops rows above it and sets `more`. When no table fills its
   limit, the cursor is `window.drained_cursor()`.
4. Return `window.pass_horizon(&page.next)` as `horizonRevision` with the page. It is set while a
   rebuild from zero is still below the purge horizon or inside its revision, and lets the next
   page through the horizon check. Without it an owner with more than a page of old rows never finishes a rebuild.

The `(revision, id)` cursor is what makes shared revisions safe. With a revision-only cursor, a
page that ends inside a revision skips the rest of it. The `revision <= hi` filter stops a writer
that commits between two table reads from pushing the cursor past a row the client never saw.

The README doctest under
[Guarding pulls](../../rust/crates/baukit-sync/README.md#guarding-pulls) is a complete
`pull_page` function for two tables, including the error mapping. Copy it rather than retyping it.
Its error mapping turns `PullCursorError::ResyncRequired` into this response:

- status 409, `RESYNC_REQUIRED_STATUS`
- code `resync_required`, `RESYNC_REQUIRED_CODE`
- detail `horizonRevision`, `HORIZON_REVISION_DETAIL`, holding the horizon

Owner ids, table names and deleted data stay out of the response. A client that stored a
revision-only cursor converts it with `PullCursor::after_revision(n)`. `PullCursor::START` is the
full rebuild cursor.

Test the pull against your own SQL with `baukit_test::check_pull_conformance`. It seeds several
rows per revision and checks that paging returns each row once. When your page merges more than two tables,
or the endpoint has a page size of its own, call `check_pull_conformance_with` and name both in
`PullConformanceOptions`. The check only finds a table that your pull leaves out when the adapter writes to it.

## 5. Purge old tombstones

Skip this step if you keep tombstones forever. Otherwise each purge raises a per-owner horizon,
the greatest purged revision. A cursor above zero and below the horizon, or inside the horizon's
revision, gets `resync_required`, and the client rebuilds from zero.

Describe each syncable table as a `baukit_sync::purge::TombstoneTable`. The selector binds the
cutoff as `$1` and the batch limit as `$2`, returns `id`, `owner_id` and `revision`, and locks with
`FOR UPDATE SKIP LOCKED`. If the table calls its owner `user_id`, select `user_id AS owner_id`. The
delete binds the selected ids as `$1` and their owners as `$2`. List children before parents. The
selector compares the cutoff with a time the server set, never with one the client sent. If users
see the time of the client, keep it in a [second
column](../migrations/sync-pull-window.md#purge-by-the-time-of-the-server). The [purging
section](../../rust/crates/baukit-sync/README.md#purging) of the README has a parent and child
example as a doctest.

A selector keeps a row while any other synced row still points to it, also when the server has no
foreign key for that reference. Otherwise the purge removes the target, and a device that starts from
zero gets a row whose target never comes. Add one `NOT EXISTS` for each table that refers to the row.

The generated `SYNCED_TABLES` in `backend/crates/<app>-postgres/src/lib.rs` lists them, and the daily
[maintenance run](jobs.md#one-run-for-every-purge) purges tombstones older than 90 days with
`tombstone_purges`. To run it yourself, call `purge_tombstones(pool, &tables, cutoff, limit)` from a
recurring job. Each batch is one
transaction that deletes at most `limit` rows and raises each affected owner's horizon. An owner
that is mid-write, mid-pull or mid-purge is skipped and picked up next time. Derive the cutoff from
the job's slot, not the wall clock, so a retried attempt purges the same rows. The README's
`purge_slot` doctest does this with `baukit_jobs::FixedUtcSlot`. The [jobs guide](jobs.md) shows
how to enqueue the next slot.

`baukit_test::check_purge_horizon_conformance` checks horizon growth, batch bounds, a purge racing
an open pull, owner isolation and erasure against your adapter. It also runs a full resync page by
page: the pass must finish below the horizon, and it must restart when a purge runs between two of
its pages. Two pushed deletions, from clocks 90 days behind and 90 days ahead, must stay for the
whole retention and then go.

### Erasing an owner who can come back

Deleting the `sync_revisions` row restarts the counter at zero. `open_pull_window` answers a cursor
above the counter with `resync_required`, but only until new writes pass the old cursor. If an
owner id can return, keep the counter. In one transaction delete the rows, allocate one more
revision and raise the owner's `sync_purge_horizons` row to it. The [privacy guide](privacy.md)
covers erasure in general.

## 6. Partition the local store by account

On the device, user data lives in a store whose name derives from the account. The
[local-data ownership contract](../platform/local-data-ownership-contract.md) makes this a security
boundary. The wrong account must not read another account's local data before sync even starts.

`@baukit/data-contracts` provides the pieces:

- `deriveScopedStoreName(namespace, subject)` hashes the identity with SHA-256 into an opaque store
  name. Pass the server profile id confirmed by `/me` as `subject`, not the OIDC `sub`.
- `resolveScopedStore` keeps the profile-to-store mapping in a `ScopedPersistenceRegistryStore`
  outside the domain database, and throws `PersistenceRegistryDamagedError` when its text
  cannot be parsed and `PersistenceIdentityMismatchError` on an inconsistent entry. Use `WebStorageScopedPersistenceRegistryStore`,
  `SecureStoreScopedPersistenceRegistryStore` or `KeyValueScopedPersistenceRegistryStore`. They bring the
  lock that keeps two tabs from overwriting each other's accounts. When store names derive from the
  subject, set `repairDamagedRegistry` on the lifecycle, so a damaged text does not lock every account out.
  The store keeps the damaged text under `<key>.damaged`. The next account deletion on the device deletes
  that copy, or `purgeSignedOutPartitions` once the repair is older than its `unusedForMs`. In your own
  registry store with `setAside`, also write `dropAside`, or the copy stays.
- `ScopedPersistenceLifecycle` closes the old store before it opens another, resets user-scoped
  memory, and publishes only a hydrated partition. `handleSessionExpired` and
  `handleProfileErased` handle the terminal cases. `handleAccountErased` erases the partition of an
  account when no profile is confirmed, such as after a restart. It resolves `waits-for-close` when that
  partition is still selected. The registry keeps that report, so the partition goes when it closes or
  at the next start of the app, unless a newer token confirms the profile.
- `listSignedOutPartitions`, `deleteSignedOutPartition` and `purgeSignedOutPartitions` on the lifecycle
  clean up after signed-out accounts. They never drop unsent changes without an explicit confirmation.
- `recheckServerSubjectBeforeSyncAdoption` runs right before an outbox push.

Storage adapters implement `TransactionalStorageStore`. Baukit ships
`@baukit/data-contracts-dexie` for IndexedDB and `@baukit/data-contracts-expo-sqlite` for Expo.
A custom adapter proves itself with the suites from `@baukit/data-contracts/vitest`, such as
`describeTransactionalStorageContract` and `describeScopedPersistenceContract`.

### List every store per account

Put every module-level cache, sync status store, or native reminder store into one `accountStores`
list from `@baukit/data-contracts` and pass its `resetUserScopedState` and `erase` hooks to
`ScopedPersistenceLifecycle`. Both fields are required, so every store states what happens on
sign-out (`'kept'` when persisted data stays) and on erasure (`'nothing-stored'` when nothing is on
the device). Each store runs in list order even if an earlier one fails:

```ts
const stores = accountStores([
  { name: 'sync-status', signedOut: () => syncStatus.reset(), erased: 'nothing-stored' },
  {
    name: 'reminders',
    signedOut: () => reminders.removeAll(),
    erased: ({ subject }) => reminders.eraseAccount(subject),
  },
  { name: 'item-cache', signedOut: () => itemCache.clear(), erased: 'nothing-stored' },
]);
```

### Never delete a store because of its version

A browser database whose version differs from the one your code declares is a normal state. An older tab is still
open, an update is half done, or the service worker served the previous build. The database can hold changes that
the server has never seen, and deleting it loses them. An open tab doesn't notice the delete either. Its next call
creates an empty database and goes on.

`openDexieStore` and Dexie already handle the difference:

| State | What happens |
|---|---|
| The database is older than the code | Dexie runs the missing upgrade steps and keeps the rows. |
| The database is newer than the code | Dexie opens it as it is. The old code sees the tables it knows. |
| An older tab has the database open during an upgrade | Dexie closes the connection of that tab, so the upgrade can run. The next call of the tab opens the database again. |
| Another connection doesn't close | Dexie logs a warning and the open waits until it does. |
| The open fails | `openDexieStore` closes the database and rejects. The rows stay. |

So do this instead:

- To change the schema of your own Dexie database, add a `version(n + 1)` with an `upgrade` step that converts the
  rows. Never edit a version that shipped. Keep the tables and fields that the previous build reads, because an
  older tab may still write to them.
- When the new code can't work with an older tab, ask the person to reload that tab.
- When the open fails, show the error with a button to try again. Don't start with an empty store in silence.
- When the local copy must be fetched again, run a [full resync](#apply-a-pull-page). It replaces the rows of the
  server and keeps the unsent changes.

Only `ScopedPersistenceLifecycle` deletes a store, after sign-out or erasure. For a signed-out account it counts the
unsent changes first.

### Edit a single document

For a single server document edited in place, rather than a synced collection, use
`createRevisionedWriteQueue` from `@baukit/data-contracts/revisioned-writes`. It sends one write at
a time against an expected revision and keeps unknown outcomes apart from newer edits.

### Send a single request made offline

For a request that belongs to no synced row, such as a message or an order, use `createRequestQueue`
from `@baukit/sync-client/requests`. [Offline requests](offline-requests.md) describes it.

## 7. Run the client sync loop

`@baukit/sync-client` needs only `@baukit/type-guards` at its root. You write the engine. The package
supplies these parts around it.

### Schedule runs

`SyncScheduler` takes one `run()` callback and an environment. It allows one active run at a time.
It runs on start, on return to the foreground, when connectivity returns, and on an interval. From
the [sync-client README](../../typescript/packages/sync-client/README.md#expo-environment):

```ts
import { SyncScheduler } from '@baukit/sync-client';
import { createExpoSyncEnvironment } from '@baukit/sync-client/expo';

const scheduler = new SyncScheduler(() => engine.run(), createExpoSyncEnvironment());
```

Do not skip a sync because `isInternetReachable` from `expo-network` is false. On Android that value only
says that the system could not reach its own probe hosts. Your server may still answer. The scheduler
starts a run when the value goes back to true. The
[async README](../../typescript/packages/async/README.md#device-network-state) has the rule.

A web app uses `createBrowserSyncEnvironment` from `@baukit/sync-client/browser`. A local write
calls `scheduler.requestFollowUp()`, which queues one more run if a run is active. Pass a `retry`
option to back off after a failure, with `fullJitterBackoffMs` from `@baukit/api-runtime/backoff`
as the delay policy. The README has the full retry example.

### Talk to the server

`SyncTransport` wraps an injected `fetch` or an existing API client's request function. It turns
failures into typed errors: `SyncAuthError` for 401, `SyncRateLimitError` for 429 with `retryAt`,
`SyncNetworkError` for transport failures and timeouts, `SyncServerError` for other statuses, and
`SyncPartitionMismatchError` when the body carries the partition-mismatch code. Every request has
a 30 second deadline by default, `DEFAULT_REQUEST_TIMEOUT_MS`. Pass `partitionId` to send the
partition header with a push. `request` resolves to `unknown`; narrow it with a guard from
`@baukit/type-guards`.

### Push in dependency order

`rankPushBatch` groups queued changes per entity, keeps the newest change for each, and orders the
batch so a parent never follows its children. `isHeldBack` drops a parent whose required children
are still unsent. `coveredChangeIds` lists every outbox row one server outcome settles.

Before you acknowledge anything, call `validatePushOutcomeCoverage`. It throws if a submitted
entity has no outcome.

### Apply a pull page

Call `validatePullPage(currentCursor, page, compare)` before following `hasMore`. It throws on a
cursor that regresses or does not move. Then apply the rows with
`commitCursorAfterLocalTransaction`, which stores the cursor only after the local transaction
resolves. A failed local apply then cannot skip remote changes.

Rows come by revision, not parents first. A parent that somebody changed later has a higher revision
than its child, so the child comes earlier, maybe a page earlier. One page therefore can hold a row
whose target is missing. A local foreign key between synced tables, or a check of your own that the
target exists, refuses that row. An old app also meets types and values that it does not know, and two
rows can swap a unique value. If such a row rolled the page back, every retry would get the same rows and
the device would stop syncing. If the app dropped it, the cursor would move past it, and the server
would not send it again.

`applyPulledRows` from `@baukit/data-contracts` keeps such rows aside. It undoes the writes of a
refused row, stores that row as the server sent it, and applies the others. Store the cursor in the
same transaction afterwards:

```ts
import { applyPulledRows, RowRefusedError } from '@baukit/data-contracts';
import { sqliteRowRefusal, sqliteRowTransaction } from '@baukit/data-contracts-expo-sqlite';

const refused = await connection.transaction(async (transaction) => {
  const reports = await applyPulledRows({
    transaction: sqliteRowTransaction(transaction, 'product'),
    rows: page.rows,
    pullCompleted: !page.hasMore,
    appVersion,
    refusalOf: sqliteRowRefusal,
    applyRow: async (context, row) => {
      const table = tables.get(row.type);
      if (table === undefined) throw new RowRefusedError('unknown_type');
      await table.write(context, row);
    },
  });
  await writeCursor(transaction, page.cursor);
  return reports;
});
```

- `applyRow` parses the row with a guard and throws `new RowRefusedError('invalid')` when it cannot read
  it. It writes only through the context it gets, and leaves a newer local row or edit as it is. A call can
  run it more than once for the same row, because it tries the whole page first.
- Call it for every page, also for an empty last one. The kept rows get their next try when
  `pullCompleted` is true. A row that waits for a parent or a unique value gets one in every pull. A row
  of an unknown type or with an unreadable value gets one after `appVersion` changed.
- Pass `releaseUniqueValues` when a synced table has a unique column. Without it two rows that swap
  their values stay refused.
- Use it for the server's rows in a push answer as well.
- Any other error, such as a full disk, rejects the call and rolls back the page and the cursor.
- The result has type, reason and count of the rows refused for the first time, and is safe to log. The
  kept rows themselves hold personal data. Never log or push them, and don't count them as unsent changes.

A web app does the same with `dexieRowTransaction` and `dexieRowRefusal`. See
[refused rows](../../typescript/packages/data-contracts/README.md#refused-rows).

With `new ExpoSqliteConnection(database, { foreignKeys: false })` SQLite accepts a child without its
parent, so the app shows it as incomplete instead of keeping it aside. `ON DELETE` then does nothing,
and the app deletes the children itself. A `DEFERRABLE INITIALLY DEFERRED` foreign key fails only at the
commit and stops the pull, so declare none between synced tables.

On a 409 `resync_required`, clear server-backed rows and the refused rows and write the zero cursor in
one local transaction, keep pending writes and rejection records, and pull from zero. Store each page's
`horizonRevision` with its cursor, send it with the next pull, and clear it on reset. The
`@baukit/sync-client` README section on resync passes has the rule.

That reset empties the list until the last page is there. An app whose rows fit in memory can download all
pages first and swap the rows in one transaction instead, see
[first load and full resync](../../typescript/packages/data-contracts/README.md#first-load-and-full-resync).
A first load into an empty store needs no swap: write its pages as they arrive.

Start the same reset when `hasExpiredRefusedRows` is true. A row has then been refused for more than 90
days, and the server may have deleted it since. The check belongs at the start of a run.

The generated pull route also takes `deviceId`, a UUID the client creates once per install and
keeps across sign-ins. Send it with every pull. A cursor belongs to one device, and a trace build
names the device in its SyncPull lines (`SyncTrace::for_client`), so the model checks each device of
an account as its own client. Without it, two devices of one account read as one client whose cursor
moves backwards.

The generated account erasure locks the owner's `sync_revisions` row `FOR UPDATE` before it
deletes items, so it waits for an open pull and a later pull waits for it. It raises the counter and
the purge horizon to one new revision, so every device's next pull gets `resync_required`, and a
trace build logs it as SyncPull `Erase` (`SyncTrace::erased`).

When a table query of the generated pull fails after `open_pull_window`, for example while
PostgreSQL fails over, the pull calls `SyncTrace::pull_failed` before the transaction rolls back, and
a trace build logs SyncPull `Abort`. A product that adds tables to the pull calls it on each query's
error.

### Settle a refused edit

A client settles a refused (`superseded`) edit only together with the server's row, in one local
transaction, also when it already has the revision of that row.

### Show status

`SyncStatusStore` is the observable sync status. Call `setSyncing`, `setIdle`, `setFailure` and
`setAttention` from the engine. It applies the contract's ranking: an actionable rejection
outranks a transport failure, and unsent work outranks a bare error. `deriveInitialSyncState`
maps a snapshot to `unknown`, `syncing`, `offline-cached`, `sync-error-cached` or `settled`, so a
cold start does not flash an empty screen. After a failed first pull it stays at one of the cached
states while the engine retries, so show your start page only for `unknown` and `syncing`. After each pull call
`setRefusedRows(await countRefusedRows(store.refusedRows))`. The run still succeeds. `refusedRowTexts` from
`@baukit/sync-client/messages` picks the text to show, in English, German and Spanish: "Some entries need an
update" when a newer app can read at least one of the rows, otherwise "Some entries can't be shown yet",
because those rows wait for other data. Persist both timestamps and restore them with `status.hydrate`.

`pendingCount` is the number of the engine's last call and can be 0 although a change waits. Call
`setPendingCount` with the outbox count after a local write to update the shown number while a sync is
idle or running. Before a sign-out or a deletion of local data, count the outbox in the storage, with
the function behind `countUnsentChanges`.

### Show synced preferences

A preference that a sync writes to the local store shows only after the controller reads the store
again. Call `refresh()` on the `@baukit/preferences-core` controller when `refreshRevision` of the
status snapshot changes. An update that starts before or during that read wins for its keys, and
nothing is published when no value differs. Compare the revision with `!==`, because `reset()` sets
it to 0. It also rises after a failed run, which may have applied some changes before it failed.

The mobile template does this in `AppShell`. Pass it the revision:

```tsx
const syncRevision = useSyncExternalStore(
  (listener) => syncStatus.subscribe(listener),
  () => syncStatus.getSnapshot().refreshRevision,
);

<AppShell syncRevision={syncRevision} telemetry={telemetry}>
```

It then applies the synced language, appearance and analytics consent without a restart. The sync has
to write to the `RecordStore` that the app opens in `src/app-shell.tsx`.

### Order timestamps

If your conflict rule needs ordered timestamps, `HybridLogicalClock` from
`@baukit/sync-client/hlc` and `baukit_sync::hlc` share one integer encoding,
`wall_time_ms * 1000 + counter + 1`. Rust and TypeScript compare stored values directly. The clock
orders timestamps. Choosing the winning record is still your code.

Take the timestamp of a push as `baukit_sync::hlc::ClientTimestamp`, and merge and store `HlcTimestamp`. The
only way from one to the other is `accept`, which refuses a timestamp more than a day ahead of the server.
Answer a refused row with a rejected outcome and the code `remote_too_far_ahead`, and accept the rest of the
batch. The [baukit-sync README](../../rust/crates/baukit-sync/README.md#timestamps-of-a-push) has the handler
and the [client README](../../typescript/packages/sync-client/README.md#a-refused-timestamp) the repair.

## 8. Prove the client

On the server side, the `test-support` feature of `baukit-sync` adds `memory::MemorySyncStore`. It
pulls through the same window and merge code as the PostgreSQL path, passes the pull-conformance
helper, and `tests/adapter_vs_fake.rs` holds it equal to the reference schema.

On the client side, `createSyncConformanceTests` from `@baukit/sync-client/conformance` returns
plain async cases for any test runner. Your adapter supplies two isolated clients, a fake server, and the wire and
local-storage callbacks. The cases cover replay, rollback, cursor paging, stale pulls over pending
writes, a page pulled before an accepted push, a push whose answer was lost, refused edits of a pulled
row, rows that the app refuses, dependency order and two-client convergence with a tombstone. Set the optional
`fullResync` field once you purge tombstones, and extra cases cover the horizon, the reset and a resync with an
unresolved refused edit. Its optional `swap` adds the cases for a resync in one transaction.
The [conformance section](../../typescript/packages/sync-client/README.md#conformance-harness)
lists every callback. `traceSyncConformance` wraps the adapter, so that every case writes a trace for the
TLA+ model [ClientSync](../../models/ClientSync/README.md).

## Reference

- [baukit-sync README](../../rust/crates/baukit-sync/README.md)
- [baukit-sync integration tests](../../rust/crates/baukit-sync/tests/)
- [baukit-test README](../../rust/crates/baukit-test/README.md)
- [`@baukit/sync-client` README](../../typescript/packages/sync-client/README.md)
- [`@baukit/data-contracts` README](../../typescript/packages/data-contracts/README.md)
- [`@baukit/data-contracts-dexie` README](../../typescript/packages/data-contracts-dexie/README.md)
- [`@baukit/data-contracts-expo-sqlite` README](../../typescript/packages/data-contracts-expo-sqlite/README.md)
- [Offline readiness contract](../platform/offline-readiness-contract.md)
- [Local-data ownership contract](../platform/local-data-ownership-contract.md)
- [Replay-safe mutations](../platform/replay-safe-mutations.md)
- [Live-row caps](../platform/live-row-caps.md)
- [Resource budget contract](../platform/resource-budgets-contract.md)
- [`baukit-offline-sync` skill](../../agent-skills/skills/baukit-offline-sync/SKILL.md)
- [ADR 0022: client-local data partitions](../adr/0022-client-local-data-partitions.md)
- [ADR 0023: sync revisions and pull window](../adr/0023-sync-revisions-and-pull-window.md)
