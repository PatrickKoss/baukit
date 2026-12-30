# `@baukit/data-contracts-dexie`

A product-neutral Dexie 4.x implementation of `@baukit/data-contracts` for web
applications that need key/value data, ID-ordered records, portable schema
metadata, and compound write transactions.

```ts
import { openDexieStore } from '@baukit/data-contracts-dexie';

interface CachedRecord {
  readonly id: string;
  readonly value: string;
}

const storage = await openDexieStore<CachedRecord>('product-cache');
await storage.withTransaction(async (transaction) => {
  await transaction.records.put({ id: 'record-1', value: 'local' });
  await transaction.keyValues.set('outbox:mutation-1', {
    entityId: 'record-1',
    operation: 'put',
  });
});
await storage.close();
```

The package owns four generic IndexedDB object stores. It does not define
product tables, entity relationships, soft-delete behavior, revisions, sync
protocols, or database naming policy.

Authenticated products should resolve an opaque name with
`@baukit/data-contracts` before calling `openDexieStore`. The fake-IndexedDB and
Chromium/WebKit suites run the shared offline E→F→E identity-transition cases
in addition to the transaction contract.

`dexiePartitionStorage({ countUnsentChanges })` returns the `countUnsentChanges` and `erase` hooks of
`ScopedPersistenceLifecycle` for `DexieStore` databases. The lifecycle uses them to list and delete the
data of [signed-out accounts](../data-contracts/README.md#data-of-signed-out-accounts). Pass `databaseName`
when the `open` hook does not use `storeName` as it is. A product with its own Dexie schema writes the two
hooks itself.

## Refused rows

`openDexieStore` keeps [refused rows](../data-contracts/README.md#refused-rows) in schema version 2. An
older app version still opens the database afterwards and doesn't see that table. Don't delete a database because
its version differs, see [the guide](../../../docs/guide/data-and-sync.md#never-delete-a-store-because-of-its-version).

A product with its own Dexie schema adds a table and calls `enableAttempts` before the database opens:

```ts
const database = new Dexie(storeName);
database.version(2).stores({ tags: 'id, &slug', refused: DEXIE_REFUSED_ROWS_SCHEMA });
enableAttempts(database);

await database.transaction('rw', database.tables, async (transaction) => {
  await applyPulledRows({
    transaction: dexieRowTransaction(transaction, 'refused'),
    refusalOf: dexieRowRefusal,
    applyRow: (context, row) => writeTag(context, row),
    rows: page.rows,
    pullCompleted: !page.hasMore,
    appVersion,
  });
  await transaction.table('meta').put(page.cursor, 'cursor');
});
```

IndexedDB has no savepoints. `enableAttempts` records what an attempt overwrites and writes it back when
the attempt rejects. IndexedDB checks unique indexes only, so `applyRow` itself looks for a missing parent
and throws `new RowRefusedError('missing_reference')`.

## Transaction model

Nested transactions explicitly join the ambient transaction when they are
started through the callback's transaction-scoped context:

```ts
await storage.withTransaction((transaction) =>
  transaction.withTransaction((sameTransaction) => sameTransaction.records.put(record)),
);
```

Compose transactional repositories from that scoped context. A call on the
root `storage` object is an independent transaction and is serialized behind
transactions that already started. Do not wait for a root call inside the
callback. IndexedDB starts the root call only after the open transaction has
ended, so the browser commits what the callback wrote until then, the root call
is stored too, and `withTransaction` rejects with `storage_closed` or
`PrematureCommitError`.

The context belongs to its transaction, not to Dexie's promise zone. Call it
only from the callback. A browser accepts a request only while the transaction
is active, so a call from an event handler or a timer rejects with
`storage_closed`, stores nothing and leaves the transaction as it was. A call
the browser accepts commits or rolls back with the transaction.
Once the callback settles, the context rejects every call with `storage_closed`.
Await each call inside the callback. A chain that starts its next call after the
callback has settled is refused. Awaiting a call of an open or failed
transaction elsewhere does not affect later root calls.

Prepare network, native, crypto, filesystem, or other external promise results
before opening a write transaction. While the callback waits for anything other
than a call on its context, the browser's IndexedDB request queue drains and the
transaction commits early. Keep the callback limited to the complete local write set.

Do not blanket-ignore Dexie's `PrematureCommitError`. That error can mean the
browser committed only an early subset of the intended writes. Treating it as
success without proof can silently split a compound operation. Acceptance
tests must observe every intended write, the matching outbox entry, and full
rollback when any step fails.

Quota failures surface as `StorageError` with code
`storage_quota_exceeded`. After `close()` resolves, operations fail with code
`storage_closed`.

## Diagnosing failed database opens

On a full disk, WebKit can reject `open()` with `UnknownError: Unable to open
database file on disk`, which looks like a damaged database. `openDexieStore`
calls `classifyDexieOpenFailure` automatically when `open()` fails. Apps with
their own `Dexie` subclass can call it in their `open()` catch handler:

```ts
import { classifyDexieOpenFailure } from '@baukit/data-contracts-dexie';

try {
  await database.open();
} catch (cause) {
  database.close();
  throw await classifyDexieOpenFailure(cause);
}
```

When `cause` is an `UnknownError`, `classifyDexieOpenFailure` opens a temporary
database under a unique name, writes 4 MiB into it, and deletes it afterwards.
If that write fails with a quota or `UnknownError`, it returns a `StorageError`
with code `storage_quota_exceeded` so callers do not offer to delete the user's
data. Any other outcome (including timeout or `blocked`) returns the original
failure unchanged.

## Unique index failures during schema upgrades

When a schema upgrade adds a unique index (`&column`) and stored rows contain duplicates, the first request of the
`.upgrade()` callback fails with `InvalidStateError` in Chromium and with `AbortError` in WebKit. Dexie rejects `open()`
with that error, so nothing names the index. `reportIndexFailure` waits until the browser has filled the new indexes and
rejects with the `ConstraintError`:

```ts
import { reportIndexFailure } from '@baukit/data-contracts-dexie';

database
  .version(2)
  .stores({ items: 'id, &slug' })
  .upgrade(
    reportIndexFailure((transaction) =>
      transaction.table('items').toCollection().modify({ isChecked: true }),
    ),
  );
```

The stored rows stay as they were. To repair them, remove the duplicates in a version of its own before the version that
adds the index.

## Verification

`pnpm test` uses `fake-indexeddb` and stays fast. The browser suite is a
separate Chromium and WebKit gate. Install browsers into a repository-local
cache and run it from the repository root:

```bash
PLAYWRIGHT_BROWSERS_PATH="$PWD/typescript/.playwright-browsers" \
  corepack pnpm --dir typescript --filter @baukit/data-contracts-dexie \
  exec playwright install --with-deps chromium webkit
PLAYWRIGHT_BROWSERS_PATH="$PWD/typescript/.playwright-browsers" \
  corepack pnpm --dir typescript --filter @baukit/data-contracts-dexie \
  run test:browser
```

Run `corepack pnpm --dir typescript run check` for the normal workspace gate.
The package-local `check` script also includes the browser suite and therefore
expects the two browser binaries to be installed. CI should add the same
repository-local browser install and `test:browser` commands as a distinct
step; the workspace's ordinary `test` task intentionally remains fast.
