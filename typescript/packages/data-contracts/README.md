# `@baukit/data-contracts`

Runtime-neutral data contracts, measurement helpers, and executable adapter conformance tests.

The package defines JSON key/value storage, ID-ordered record storage with bounded keyset pagination, atomic transaction callbacks, and schema metadata/migration conventions. It deliberately contains no product entities and no Expo SQLite, Dexie, or Node database adapters. The one storage adapter it ships is `WebStorageKeyValueStore`, because Web Storage needs no dependency.

## Using the contracts

```ts
import type { StoredRecord, TransactionalStorageStore } from '@baukit/data-contracts';

interface Note extends StoredRecord {
  title: string;
}

type NoteDatabase = TransactionalStorageStore<Note>;
```

`TransactionalStorageStore` makes nesting and lifecycle behavior explicit.
Inside a callback, call `withTransaction` on the transaction-scoped context to
join the ambient transaction. Calls on the root store are independent and must
be serialized by the adapter. After `close()` resolves, all operations reject
with `StorageError.code === "storage_closed"`. Quota failures use
`storage_quota_exceeded`; callers never need to parse provider error text.

`KeyValueStore.clearPrefix(prefix)` deletes every key that starts with `prefix`, for example all
drafts of one account on sign-out when keys look like `draft:<account>:<document>`. Matching is
exact and case-sensitive by UTF-16 code units, no character is a wildcard, and an empty prefix
clears the store. `clear()` still empties the whole store.

`WebStorageKeyValueStore` is a `KeyValueStore` over `sessionStorage` or `localStorage`. It stores
each value as JSON text under a namespace you pass, so `clear()` and `clearPrefix()` never remove
other keys of the origin. The stored key is the namespace, U+001F and the key, so namespace
`drafts:u1` never clears `drafts:u10`. An empty namespace or one containing U+001F throws a
`RangeError`. Pass `{ migrateLegacyKeys: true }` to move keys written by versions before the
delimiter on first use. Storage failures reject the
returned promise, and a full storage rejects with `StorageError.code === "storage_quota_exceeded"`.

```ts
import { WebStorageKeyValueStore } from '@baukit/data-contracts';

const drafts = new WebStorageKeyValueStore(sessionStorage, 'app:drafts:v1:');
await drafts.set('note:new', { title: '' });
await drafts.clearPrefix('note:');
```

The older `StorageTransaction` and `Transaction` interfaces remain available
for adapters that implement only the original surface.

`ReentrantStorageTransaction.attempt(work)` runs `work` inside the open transaction. When `work` rejects, its
writes are undone, the error reaches the caller and the transaction goes on. Use the context that
`work` gets, and run attempts one after another.

## Refused rows

A pull can bring a row that the app cannot store: its type or value is newer than the app, its parent is
missing, or another row still holds its unique value. `applyPulledRows` keeps such rows in `refusedRows`
of the transaction, so that one of them does not stop the pull.

```ts
const reports = await store.withTransaction(async (transaction) => {
  const refused = await applyPulledRows({
    transaction,
    rows: page.rows,
    pullCompleted: !page.hasMore,
    appVersion,
    applyRow: async ({ records }, row) => {
      if (!isNote(row.content)) throw new RowRefusedError('invalid');
      await records.put(row.content);
    },
  });
  await transaction.keyValues.set('cursor', page.cursor);
  return refused;
});
```

It first tries the whole page in one attempt. When a row is refused, it undoes that attempt and goes row by
row. So `applyRow` can get the same row more than once in a call, and must change nothing outside the
context it gets.

Rows refused with `missing_reference` or `conflict` get another try at the end of every pull, rows
refused with `unknown_type` or `invalid` only with another `appVersion`. A newer revision replaces a kept
row, an older one does not. `releaseUniqueValues` lets rows swap unique values: it frees the unique columns
of all rows that wait for each other, and then `applyRow` writes them. It must change nothing else.

An error that is neither a `RowRefusedError` nor known to `refusalOf` rejects the call, so a full disk
rolls back the page.

A kept row is personal data. It lives in the partition's database, so account erasure and
`purgeSignedOutPartitions` delete it. `hasExpiredRefusedRows` tells when a row is older than 90 days.
Start a full resync then, which calls `refusedRows.clear()` in the transaction that resets the cursor.
`applyPulledRows` returns only types, reasons and counts, and `countRefusedRows` gives the numbers for
`SyncStatusStore.setRefusedRows`. `needsUpdate` counts the rows of an unknown type or with an unreadable
value, `waiting` the rows that a later pull can store.

## Many records at once

`RecordStore.putMany(records)` and `deleteMany(ids)` store all of the call or nothing, also outside a
transaction. When an ID comes twice, the last record wins. A missing ID of `deleteMany` is no error, and
there is no limit on the length. `list({ prefix })` returns only IDs that start with exactly that text, in
the order of all IDs, with up to `MAX_PAGE_SIZE` (1,000) records per page. A cursor belongs to its prefix.

### First load and full resync

A first load into an empty store writes each page in its own transaction, together with the cursor, the
same way as any other pull. The app shows the first rows early, and a load that stops goes on at the
last cursor. A store without a cursor can still have rows, because the app pushed them or got them in a push
answer before its first pull. The server may have deleted and purged such a row since, and no page names it. Load
that store with the swap below, or the row stays on the device for good.

After `resync_required` there are two ways to rebuild a store that has rows:

- Reset, then pull. One transaction clears the server's rows and sets the cursor to zero, and the pages
  come in as in a first load. The app shows an incomplete list until the last page, also after a restart
  without a network. It needs no memory for more than one page.
- Swap. Download all pages first, then exchange the rows in one transaction. The old rows stay visible
  until the commit, and only rows that differ are written. The download is held in memory, and one that
  stops starts again from zero.

Take the swap when the device already has rows that the person uses and all rows fit in memory. In an empty
store it only delays the first row. It needs no other path for a resync that changes nearly every row,
because `putMany` writes those in batches too.

```ts
await store.withTransaction(async ({ records, refusedRows, keyValues }) => {
  const { unsent, rejected } = await readChangedIds(keyValues);
  const incoming = new Map(
    downloaded.filter(({ id }) => !unsent.has(id)).map((note) => [note.id, note]),
  );
  const gone: string[] = [];
  let cursor: string | null = null;
  do {
    const page = await records.list({ cursor, limit: MAX_PAGE_SIZE, prefix: 'note:' });
    for (const local of page.items) {
      const remote = incoming.get(local.id);
      if (remote === undefined) {
        if (!unsent.has(local.id) && !rejected.has(local.id)) gone.push(local.id);
      } else if (isSameNote(remote, local) || (rejected.has(local.id) && !isNewer(remote, local))) {
        incoming.delete(local.id);
      }
    }
    cursor = page.nextCursor;
  } while (cursor !== null);

  await refusedRows.clear();
  await records.deleteMany(gone);
  await records.putMany([...incoming.values()]);
  await keyValues.set('cursor', lastCursor);
});
```

Read the unsent changes and the local rows inside that transaction, because the person can edit during the
download. `readChangedIds` returns two sets of row IDs, one for rows with an unsent change, also deleted
ones, and one for rows with a rejection record. A rejection record keeps a row that the server lacks, but it does not
hold back a newer row of the server. The next pull would not bring that row again, because the cursor is past
it. When the server's row can be newer than the unsent change, apply your conflict rule as in a pull.
Give rows that the app cannot read to `applyPulledRows` with `pullCompleted: true` in the same transaction. The
`swap` callback of `@baukit/sync-client/conformance` checks the unsent changes, the refused edits and rows, the cursor
and a failure before the commit.

## Resource-budget measurements

Import production measurements from the `/limits` subpath. Checks return the measured and allowed
values, or throw `LimitExceededError` with those same fields. Products choose each allowed value and
map the error into their own reason code.

```ts
import {
  checkCompactJsonUtf8Bytes,
  checkTrimmedUnicodeScalars,
} from '@baukit/data-contracts/limits';

checkTrimmedUnicodeScalars('  e\u0301  ', 2);
checkCompactJsonUtf8Bytes({ value: 'é' }, 14);
```

Text measurement trims Unicode `White_Space` scalars at both ends. It does not normalize text.
Compact JSON measurement accepts null, booleans, finite numbers, scalar-only strings, dense arrays,
and plain objects. Plain objects may use enumerable own string keys. Non-enumerable properties are
ignored. Symbol keys, accessors, custom prototypes, circular references, unsupported values,
non-finite numbers, and unpaired surrogates throw `ResourceMeasurementError`. The compact encoder
uses `JSON.stringify` property order, though property order cannot change the measured byte count.

Existing product helpers can migrate one call at a time. Replace `codePointLength(value.trim())`
with `trimmedUnicodeScalarCount(value)`, and replace a `JSON.stringify` plus `TextEncoder` byte count
with `compactJsonUtf8Bytes(value)`. Unlike raw `JSON.stringify`, the helper rejects values that JSON
would omit or replace with `null`.

`checkRange(measured: number, minimum: number, maximum: number): LimitRange` checks inclusive
bounds and returns `{ measured, minimum, maximum }`. Values below the minimum or above the
maximum throw `LimitOutOfRangeError` with those fields. All arguments must be non-negative safe
integers. Inverted bounds throw `RangeError`. Zero and equal bounds are valid.

```ts
import { checkRange, enforceLimit } from '@baukit/data-contracts/limits';

enforceLimit('intervalSeconds', 'out_of_range', () => checkRange(3600, 3600, 2678400));
```

`enforceLimit` maps `LimitOutOfRangeError` to `LimitRangeError`, a subclass of `LimitError`.
It carries `reason: 'out_of_range'`, `field`, `measured`, `minimum`, and `maximum`. Its inherited
`allowed` equals `maximum` for callers that already read maximum limit errors. Invalid arguments
and inverted bounds remain `RangeError` and pass through without becoming policy rejections.

### Limits policy files

`parseLimitsPolicy(value, schema)` validates a product's limits policy file, such as the
`limits.json` the templates generate. The schema names the supported version and the keys of each
section. The parser requires a string `$comment`, the exact version, the exact section and key sets,
and positive safe integers. Keys listed in `allowZero` as `section.key` also accept zero. Any other
shape throws `LimitsPolicyError`, whose message names the failing path but never a value. Pass the
schema `as const` so the result type follows the declared keys. Add range paths to `rangeKeys`
as `section.key`. Those entries contain exactly `{ minimum, maximum }`, with non-negative safe
integer bounds and `minimum <= maximum`. A range key cannot also appear in `allowZero`.

```ts
const schema = {
  version: 1,
  sections: { text: ['max_characters'], ranges: ['interval_seconds'] },
  rangeKeys: ['ranges.interval_seconds'],
} as const;
const policy = parseLimitsPolicy(
  {
    $comment: 'Reviewed limits.',
    version: 1,
    text: { max_characters: 200 },
    ranges: { interval_seconds: { minimum: 3600, maximum: 2678400 } },
  },
  schema,
);
// policy.ranges.interval_seconds has minimum and maximum number properties.
```

`enforceLimit(field, reason, check)` maps `LimitExceededError` into `LimitError`, which carries
`reason`, `field`, `measured`, and `allowed`. It maps range failures to `LimitRangeError` as
described above. Other errors pass through.

```ts
import {
  checkTrimmedUnicodeScalars,
  enforceLimit,
  parseLimitsPolicy,
} from '@baukit/data-contracts/limits';

const schema = { version: 1, sections: { text: ['max_characters'] } } as const;
const policy = parseLimitsPolicy(limitsJson, schema);

enforceLimit('title', 'text_too_long', () =>
  checkTrimmedUnicodeScalars(title, policy.text.max_characters),
);
```

Cross-field rules, such as one limit that must not exceed another, stay in product code after the
parse.

## Import envelopes

The `/import-envelope` subpath separates import safety from a product's file format. The product
decoder returns a safe context and an iterable of named row objects. `prepareImportEnvelope` checks
the source byte limit before calling that decoder, stops when the row limit is exceeded, rejects
fields outside the allowlist, checks strings nested inside allowed fields, decodes each row, and
runs the product's preview planner. The planner receives decoded rows but no transaction adapter.

```ts
import {
  commitImportEnvelope,
  prepareImportEnvelope,
} from '@baukit/data-contracts/import-envelope';

const preview = await prepareImportEnvelope({
  source,
  limits: { maxSourceBytes: 2_097_152, maxRows: 5_000, maxStringBytes: 8_192 },
  decodeEnvelope: decodeProductExport,
  fieldAllowlist: { notes: ['id', 'title', 'body'] },
  decodeRow: decodePortableRow,
  plan: planImport,
});

await commitImportEnvelope({
  preview,
  transaction: repositories,
  write: writeImportPlan,
  afterCommit: () => requestSync(),
});
```

The decoder still owns format and schema versions, required fields, duplicate IDs, tombstone
policy, and entity decoding. The planner owns conflicts, provenance, and deletion order.
`commitImportEnvelope` puts the complete product write behind one `withTransaction` call. It invokes
`afterCommit` only after that call resolves. Keep `afterCommit` idempotent because its failure does
not roll back the committed transaction.

This API is additive. Existing import code can migrate by wrapping its current decoder and preview
planner first, then moving the write loop into `commitImportEnvelope`. It does not require a file
format or database migration.

## Exports

The `/export` subpath is the counterpart of the import envelope. `encodeCsv` turns rows into an RFC
4180 CSV string: every record ends with CRLF, and a cell is quoted when it contains a comma, a double
quote, CR, or LF. A row holding one empty cell is written as `""` so a reader still sees one field.
The helper has no runtime dependencies; the product writes the string to a file and shares it.

```ts
import { csvNumeric, encodeCsv } from '@baukit/data-contracts/export';

const csv = encodeCsv(
  [
    ['note', 'amount', 'price'],
    ['=HYPERLINK("https://example.test")', -5, csvNumeric('1.50')],
  ],
  { byteOrderMark: true },
);
```

Formula neutralization is on by default. A text cell gets a leading apostrophe when its first
character is `=`, `+`, `-`, `@`, tab, or CR, or when `=`, `+`, `-`, or `@` follows leading spaces,
tabs, CR, or LF. Only these ASCII characters are checked. The apostrophe changes the value, so a
file that your own importer reads back must either strip it or be written with
`neutralizeFormulas: false`. Use the opt-out only for machine-read files that never open in a
spreadsheet.

Text that looks like a negative number, such as `'-5'`, is neutralized. Pass real numbers as a
finite `number` or as `csvNumeric(text)` when the formatting matters, for example `'1.50'`. Numeric
cells must match the JSON number grammar and are written unchanged. `null` is an empty cell.
`byteOrderMark: true` starts the output with U+FEFF for spreadsheet programs that need it to detect
UTF-8.

By default `null` and `''` both write an empty field, so a reader cannot tell them apart. Two options
keep them distinct for a file your own importer reads back:

- `quoteAllCells: true` quotes every text and numeric cell. A null cell stays unquoted, so `''`
  becomes `""` and `null` stays empty. A row holding only one null cell still writes `""`.
- `nullMarker: '\\N'` writes the marker unquoted for a null cell and quotes a text cell with the same
  content, so `"\N"` reads back as text. The marker must be non-empty and free of double quotes,
  commas, CR, and LF; `encodeCsv` throws a `RangeError` otherwise.

```ts
encodeCsv([[null, '\\N', '', 'x']], { nullMarker: '\\N' }); // \N,"\N",,x
encodeCsv([[null, '', -5]], { quoteAllCells: true }); // ,"","-5"
```

`CsvEncodeError.code` is `invalid_numeric_cell` for a non-finite number or a numeric cell outside
the JSON grammar, `invalid_unicode` for a string with an unpaired surrogate, or `unsupported_cell`
for any other runtime value. The error carries `rowIndex` and `columnIndex` and never the cell
value. `baukit_core::export::encode_csv` in Rust passes the same vectors
(`fixtures/export-csv/csv-encoding-v1.json`).

`ShareOutcome` names what happened after the product handed the file to the platform:

- `shared`: a share sheet or the Web Share API accepted the file. Some native share sheets report
  this even when the user closed them without picking a target.
- `saved`: the file was written to a place the user can open, such as a browser download.
- `cancelled`: the user dismissed the share or save UI and the platform said so, for example with a
  Web Share `AbortError`.
- `unavailable`: the runtime has no share or save mechanism, so nothing was attempted.
- `failed`: a mechanism was attempted and reported an error other than cancellation.

`SHARE_OUTCOMES` lists the same values. For a phone app, `@baukit/data-contracts/shared-files-expo` writes
and shares the file. The package ships no browser implementation yet.

## Copies of shared and picked files

A phone app that shares a file writes a copy into its cache folder first, and a file or image picker leaves
a copy there too. The system deletes them only when it needs the space, so they can outlive the account.
`createExpoSharedFiles` from `@baukit/data-contracts/shared-files-expo` owns these copies on Android and
iOS. It needs the optional peers `expo-file-system`, `expo-sharing` and `react-native`. Create it once per
app:

```ts
import { createExpoSharedFiles } from '@baukit/data-contracts/shared-files-expo';

export const sharedFiles = createExpoSharedFiles({
  isOldExport: (name) => /^notes-export-.*\.csv$/u.test(name),
});

const outcome = await sharedFiles.share(
  { name: 'notes.csv', contents: csv },
  { mimeType: 'text/csv' },
);
const notes = await sharedFiles.readPicked(asset.uri, () => readImport(asset));
```

- `share` writes each file into a folder of its own and resolves `shared` or `unavailable`. An Android app
  may read the file after the share sheet closed, so the copy stays there until the next clean-up. On iOS,
  and when nothing was shared, it goes at once.
- `readPicked` deletes the picked copy after `read`, also when `read` rejects. Do every check inside `read`,
  also the one for the file type. A URI outside the app's cache and `Documents/Inbox`, such as an Android
  `content://` URI, is the person's own file and stays.
- `isOldExport` names files that earlier versions of the app wrote straight into the cache folder.

The app connects four moments:

```ts
await ignoreFailure(sharedFiles.removeLeftovers(), 'the next start tries again');

const lifecycle = new ScopedPersistenceLifecycle({
  open: async (partition) => {
    await ignoreFailure(sharedFiles.openAccount(partition.subject), 'the next start tries again');
    return openStore(partition);
  },
  erase: async (partition) => {
    await sharedFiles.eraseAccount(partition.subject);
    await deleteStore(partition);
  },
  // the other options
});

async function signOut() {
  await auth.signOut();
  await sharedFiles.removeAll();
}
```

- `removeLeftovers` runs at the start, before the person can pick a file. It clears the export folder, the
  folders of `expo-image-picker`, `expo-document-picker` and `expo-print`, and the old exports.
- `openAccount` clears everything when another account opens, or after a sign-out.
- `eraseAccount` belongs in the `erase` hook, which runs for a deleted account and for a partition past its
  retention limit. When it rejects, the erasure stays open and runs again.
- `removeAll` belongs beside the call that signs out. Don't call it whenever the app has no account. That is
  also the case while the session is being checked and just before a session is reported as expired.

A file that another app opened in this one lies in `Documents/Inbox` on iOS. The start leaves it there,
because it can be the file the app was started with. `readPicked` and `removeAll` delete it.

`createSharedFiles` in `@baukit/data-contracts/shared-files` holds the same rules without Expo. It takes a
`SharedFileSystem` and a `ShareSheet`.

## Revisioned writes

The `/revisioned-writes` subpath sends edits of one server document one at a time, each checked
against a revision. It has no React dependency. Wrap it in a hook with `useSyncExternalStore`: the
snapshot object only changes when state changes.

```ts
import { createRevisionedWriteQueue } from '@baukit/data-contracts/revisioned-writes';

const queue = createRevisionedWriteQueue({
  initial: { scope: accountId, document: noteId, acknowledgedRevision: loaded.revision },
  write: async ({ scope, document, value, expectedRevision, afterUnknownOutcome, signal }) => {
    const response = await api.saveNote(scope, document, value, {
      ifMatch: expectedRevision,
      idempotencyKey: await keyFor(document, value, expectedRevision),
      signal,
    });
    if (response.status === 409) {
      return { kind: 'conflict', currentRevision: response.revision, conflict: response.body };
    }
    if (!response.ok) {
      return { kind: 'rejected', error: response.problem };
    }
    return { kind: 'accepted', revision: response.revision };
  },
  signal: pageLifetime.signal,
});

queue.enqueue(editedValue);
await queue.flush();
```

The snapshot keeps two values apart. `acknowledgedRevision` is the last revision the server
confirmed. `unsent` is the local value no write has carried yet. A write sends the value it took
from `unsent` with the acknowledged revision as `expectedRevision`. Edits made while that write is
in flight go into a fresh `unsent` and the status stays `dirty`. An acknowledgement for the older
value never marks the newer one saved. Queued edits are combined with `coalesce(older, newer)`,
which keeps the newer value by default. Pass your own function when a write carries a patch instead
of the whole document.

`enqueue` never sends. Debounce in the product and call `flush`. Concurrent `flush` calls share one
drain, which resolves with the snapshot once the queue is idle or paused.

The write callback reports one of three outcomes:

- `accepted` stores the new revision and sends the next unsent value, if any.
- `rejected` means the server refused the write before accepting it. The value goes back into
  `unsent`, merged with newer edits, and the status is `failed`. `flush` or `retry` sends it again.
- `conflict` pauses the queue with the server's revision and conflict payload. Nothing more is sent
  until the product calls `reset` with a revision it trusts. To keep the local value, `reset` to
  the current server revision and `enqueue` the value again.

A throw from the write callback, or a rejected promise, means the outcome is unknown. The server may
have applied the write and lost the response. The queue moves to `unknown-outcome` and keeps the
exact value and expected revision in `uncertain`, apart from newer edits. `flush` does nothing in
that state. `retry` sends the same value and revision with `afterUnknownOutcome: true`, so the
product can reuse its idempotency key. Otherwise read the server and call `reset`. The queue never
treats an unknown outcome as a failure that happened before the server accepted the write.

`reset(next)` is the generation fence for an account or document switch. It aborts the current
write through the `signal` passed to the callback, drops unsent and uncertain state, and ignores
any late result of the old generation. `cancel()` does the same and keeps the queue in `cancelled`
until the next `reset`. Aborting the injected `signal` option calls `cancel`.

Status is `cancelled`, `writing`, `failed`, `unknown-outcome`, `conflict`, `dirty`, or `idle`, in
that order of precedence. `error` holds the `rejected` error or the thrown value.

## Durable drafts

The `/durable-draft` subpath keeps an unsent form value in any `KeyValueStore`, so it survives a
reload or crash. It has no React dependency.

```ts
import { createDurableDraft, type DraftCodec } from '@baukit/data-contracts/durable-draft';

const noteCodec: DraftCodec<NoteDraft> = {
  version: 2,
  encode: (value) => ({ body: value.body, baseRevision: value.baseRevision }),
  decode: (value, version) => decodeNoteDraft(value, version),
};

const draft = createDurableDraft({
  store,
  key: (scope: { accountId: string; noteId: string }) =>
    `note-draft:${scope.accountId}:${scope.noteId}`,
  codec: noteCodec,
});

await draft.open({ accountId, noteId }, { body: loaded.body, baseRevision: loaded.revision });
draft.update({ body: editedBody, baseRevision: loaded.revision });
await draft.save();
```

Storage holds `{ version, value }`. The codec owns the value: `encode` returns JSON, and `decode`
receives unchecked JSON plus the stored version and returns `decoded`, `corrupt`, or
`unsupported-version`. Validate every field in `decode`. A decoded value from an older version
counts as upgraded, so the draft opens dirty and the next `save` rewrites it. The helper returns
`unsupported-version` without calling `decode` when the stored version is above `codec.version`,
and `corrupt` when the envelope is malformed or `decode` throws. Keep a server base revision or ETag
inside the value when the product needs it for a later conflict check.

An open snapshot has two groups of state. `recovery` says what `open` found: `none`, `restored`,
`corrupt`, `unsupported-version`, or `unavailable` when the read failed. `persistence` says what
storage is doing now: `loading`, `idle`, `saving`, `clearing`, or `failed`. `dirty` is true when
the value differs from what storage holds, and `localRevision` counts local changes. A restored
draft can also be dirty.

`open` never writes or deletes. While recovery is `corrupt` or `unsupported-version`, `save`
resolves `blocked` so the unreadable data stays in place. Call `clear({ reason: 'discarded' })` to
remove it.

`clear` takes the reason for the deletion:

- `{ reason: 'submitted', localRevision }` reports that the server confirmed the value at that local
  revision. The snapshot shows `submission: 'confirmed'` and keeps the value visible. If the user
  edited after that revision, the stored draft stays and `clear` resolves `newer-edits-kept`.
- `{ reason: 'discarded' }` deletes the draft and returns the value to the one passed to `open`.

A failed deletion rejects with a `DraftPersistenceError` and stays in the snapshot as
`persistence: 'failed'`. After a submission, `submission` stays `confirmed`, so the product can tell
"the server has it, but the local copy may come back" apart from "nothing was sent". Read, write,
and delete failures use `DraftPersistenceError` with `code: 'draft_persistence_failed'` and an
`operation`. The message never includes the key or the value.

`open` for a new scope fences the previous one. Storage work of the old scope that had not started
is skipped and resolves `stale`. Work that already started finishes but does not change the new
snapshot. All storage work runs in order, so switching from A to B and back to A reads what A's last
write left. `close()` does not save; call `save` on `pagehide` or when the app moves to the
background.

`move(scope)` hands the open draft to another scope. The usual case is a "new note" draft whose
server create just succeeded:

```ts
await draft.clear({ reason: 'submitted', localRevision });
await draft.move({ accountId, noteId: created.id });
```

When the value is dirty or came from storage, `move` writes it under the new key first, replacing
anything stored there. It then deletes the old key in every case. The value, `localRevision`, and
`submission` stay as they were, and later saves go to the new key. A corrupt or unsupported draft
resolves `blocked`. If the write or the delete fails, `move` rejects with a `DraftPersistenceError`,
the draft stays on the old scope, and calling `move` again retries it. `move` does not remember where
a draft went. If a second editor still holds the old scope, the product stores its own pointer from
the old scope to the new one.

`isScopeActive` fences writes when several editors can hold the same scope, for example two tabs
with a shared lease. The helper calls it before every write or delete of `save`, `clear`, and
`move`, for both scopes of a move, when the queued work starts. When it returns false the operation
resolves `stale` and storage is not touched. Reads are not fenced.

```ts
const draft = createDurableDraft({
  store,
  key: noteDraftKey,
  codec: noteCodec,
  isScopeActive: (scope) => lease.holds(scope.accountId),
});
```

Snapshots are read through `getSnapshot()` and `subscribe`, which suit `useSyncExternalStore`. The
stored value itself is always read asynchronously, because `KeyValueStore` is asynchronous over
IndexedDB and SQLite. Render the loading state while `persistence` is `loading`. With
`WebStorageKeyValueStore` that lasts one microtask.

## Authenticated partitions

`deriveScopedStoreName(namespace, subject)` hashes a length-delimited canonical
identity with SHA-256 and returns an opaque name. Browser and Node runtimes use
`globalThis.crypto.subtle`. React Native must install a standards-compatible
Web Crypto polyfill before calling the default helper, or inject a
`ScopedPersistenceDigest`; the generated Expo template injects `expo-crypto`.

Keep `ScopedPersistenceRegistryStore` outside the domain database (for example,
SecureStore or localStorage). Give `SecureStoreScopedPersistenceRegistryStore` an object whose
`setItemAsync` sets `keychainAccessible`, not the SecureStore module itself.
`KeyValueScopedPersistenceRegistryStore` keeps the registry under one key of any storage with `get`, `set`
and `delete`, such as IndexedDB. Every registry store has a `withLock` that keeps two tabs from overwriting each
other's accounts. The stores of this package bring it. In your own store, return
`withWebLock(key, operation)`. It takes a Web Lock, or waits in a queue of the process where the platform
has none. `resolveScopedStore` validates all versioned metadata.
A text that cannot be parsed throws `PersistenceRegistryDamagedError` with code
`persistence_registry_damaged`. Unknown-version, inconsistent, or digest-mismatched metadata throws
`PersistenceIdentityMismatchError` with code `persistence_identity_mismatch`. Both throw before a domain
store is opened.
A store name may belong to only one registry entry,
including across namespaces.

`ScopedPersistenceLifecycle` immediately hides stale handles, closes before it
opens another subject, resets product-provided user-scoped memory, and publishes
only an open/migrated/hydrated partition. Call `handleSessionExpired(subject)` for a
terminal authentication expiry; it closes and blocks without inventing a
subject switch. For the auth reason `profile_erased`, call `handleProfileErased(subject)`
with a configured `erase` hook. It closes and deletes the partition of `subject`,
removes its registry entry, and ends blocked with reason `profile-erased`. The registry names the
partition when it is still opening or when an earlier start of the app opened it. The
`cleanup` field is `pending` while the transition is queued or running, `complete`
after erasure or when this device has no partition of `subject`, and `failed` if closing or
erasing fails, the registry cannot be read, or no `erase` hook is configured. The `error` is a sign-in reminder
unless cleanup fails, when it holds the cleanup error. Show a cleanup-failure
alert only when `cleanup === 'failed'`. The lifecycle retains the partition
context after `clear()` or `handleSessionExpired(subject)`, so token clearing can happen
before the erasure event. Cleanup failures retain the registry entry. Selecting
the erased subject again preserves its cleanup outcome and error. Concurrent
selection cannot reopen the erased profile; a new profile ID opens a fresh
partition after cleanup. The registry entry is marked before anything is deleted, so the next start
finishes a deletion that failed or that the end of the app cut off. When the mark cannot be written, the
deletion still runs, and `cleanup` is `failed`. The same goes for a registry that cannot be read. A mark
that was set before then stays, and the next start deletes again. With a custom `resolveStore` the call asks it
for the store name, so `erase` also runs for a profile that this device never had.

When a start finds an unfinished deletion of the account that signs in and the deletion fails again, the state
is blocked with `unfinished-erasure-failed` and the `subject`. Offer a retry as for `initialization-failed`:
the next `selectSubject` deletes again.

While another profile is selected or opens, `handleProfileErased(subject)` deletes the partition of `subject` in
the background. The open partition, the state and the user memory stay as they are. The call resolves when the
data is gone or this device never had it. When the deletion fails, or the registry cannot be read, it rejects.
`failedErasures` then lists it, the state does not change, and the next transition tries again. When
`resolveStore` fails, there is no store name to try again with, so the call only rejects.

After a restart no profile is confirmed, so a `profile_erased` answer names only the account of its token.
Pass `account` and `erased` to `useSessionPersistence`, or `selectSubject(profileId, account)` and
`handleAccountErased(erased)` to the lifecycle:

```ts
useSessionPersistence(lifecycle, {
  profileId,
  sessionExpiredReason,
  account: unverifiedTokenAccount(accessToken),
  erased: sessionExpiredEvent?.erased,
  client: authClient,
});
```

`client` is optional. With it the hook hears a `profile_erased` event itself and deletes the named profile
at once. Without it, a session or another end that arrives before React renders this one hides the event,
and the data stays. An event that names only the account also counts when React renders another end instead.

An answer can also say that a profile is erased after its account left. The session of the next account
must stay then, so this goes another way:

```ts
export const otherErasures = new ErasedProfileReports();

createApiRuntime({
  ...options,
  onOtherProfileErased: ({ subject, refusedAccount }) =>
    otherErasures.report({ profileId: subject, account: refusedAccount }),
});

useSessionPersistence(lifecycle, { ...session, otherErasures });
```

In a browser, also pass the erasures that another tab reports late:
`browserSessionClient.onOtherProfileErased(otherErasures.report)`.

A report made while no hook is mounted waits for the next one. A deletion that fails is in
`failedErasures`, and the next transition tries again.

A report has these limits:

- `profileId` must be the ID that the app passes to `selectSubject`, or as `profileId` to
  `useSessionPersistence`. With any other value, such as a counter that `sessionSubject` returns, nothing is
  deleted, and nothing fails.
- With an opaque token, or an `account` that is left out, it deletes nothing, also when the profile ID is
  known.
- A profile that is still selected goes when its partition closes, but only if the report has a `profileId`.
  A report with an account alone is not repeated, because the same token can have confirmed a new profile
  by then.
- A report that waits for the partition to close is in the registry entry. When the app ends before that,
  the next start deletes the partition instead of opening it. A newer token that confirms the profile
  takes the report back.
- A report that waits for a hook or for a registry that could not be written is only in memory. When the
  app ends before that, it is gone and the data stays. It goes when the same account is refused again on
  this device, or with `purgeSignedOutPartitions`.

`handleAccountErased` resolves with what it found, so a test in your app can prove that the ID is right:

- `erased`: At least one partition is deleted.
- `waits-for-close`: The partition of `profileId` is still selected and goes when it closes, or at the next start.
- `kept`: The account has a partition, but the report does not prove that it is erased, for example because a
  newer token confirmed it.
- `not-found`: Nothing here matches. The report has another profile ID or no readable account, or no owner is
  recorded. Normal for a repeated report and on another device.

It still rejects when a deletion fails.

`unverifiedTokenAccount` comes from `@baukit/api-runtime`, `erased` from the session event of the auth
packages. The registry entry then records which account and token confirmed the profile, as a digest of the
issuer and the subject. A partition without such an owner is never erased this way, so accounts erased
before the product passed `account` stay until `purgeSignedOutPartitions` removes them. When the deletion
fails, `handleAccountErased` rejects and the state is blocked with `account-erasure-failed` and the `subject`, unless
another profile is selected by then. The next transition tries again. A partition of another account that
can't be deleted does not reject this call. `failedErasures` lists it with its `subject` and `error`, and
`dataDeleted: true` when the data is gone and only the registry entry is left. The listeners of `subscribe` hear when an entry comes or goes. Leave `account` out
when a profile has several linked logins or a login can move to another profile. The rules are in the
[local data contract](https://github.com/PatrickKoss/baukit/blob/main/docs/platform/local-data-ownership-contract.md).

Products that keep an identity account after erasure must key partitions by the
server profile ID, rather than the identity provider's subject.

Products may supply `resolveStore` to choose their own store names while keeping
the shared close/reset/publish lifecycle. That resolver validates its own
metadata and fails closed. Use
`recheckServerSubjectBeforeSyncAdoption` immediately before server identity
adoption or an outbox push.

### Damaged registry

A registry text that cannot be parsed blocks every account with the reason `registry-damaged`, also after
a sign-out. When the store names derive from the subject, turn on the repair:

```ts
const lifecycle = new ScopedPersistenceLifecycle({
  // the other options
  repairDamagedRegistry: { report: (error) => captureError(error) },
});
```

- The registry store copies the damaged text to the same key with the suffix `.damaged` and replaces an
  earlier copy. The copy holds the profile IDs of the old registry.
- The next deletion of an account on this device deletes the copy, whichever account it was. Without one,
  `purgeSignedOutPartitions` deletes it once the repair is older than `unusedForMs`. When that fails, the
  deletion of the account still counts, `report` gets the error, and the next purge tries again.
- In your own registry store with `setAside`, also write `dropAside`, which deletes the copy. Without it the
  copy stays.
- The new registry names only the signed-in account, with its derived store name.
- `report` runs once for each repair, and when the copy could not be deleted. The error names no account.
- The marks of unfinished deletions, the refusals that waited and the owners are lost. A deletion with an
  `erasureMarker` still finishes when its account signs in.
- The data of the other accounts stays on the device. The lifecycle does not list, purge or delete it. It
  comes back when its account signs in. `handleProfileErased(subject)`, and `handleAccountErased` with a
  `profileId`, still find it by the derived name.
- Conflicting store names and a registry of a newer version stay blocked. A read that failed changes nothing.
- The option throws with `resolveStore`, and with a registry store that has no `setAside`.

### Damaged store

A store that does not open blocks its account with `initialization-failed`. When the error says that the file
is damaged, offer to replace it. Its data is lost, also changes that never reached the server, so ask first:

```ts
const lifecycle = new ScopedPersistenceLifecycle({
  // the other options
  deleteDamagedStore: ({ storeName }) => deleteDatabase(storeName),
});

const result = await lifecycle.replaceDamaged(profileId);
if (result.status === 'delete-failed' || result.status === 'open-failed') showFailure(result);
```

- `deleteDamagedStore` deletes only the store. The account stays registered, so the hook keeps its consent and
  links. Pass the `erase` hook when that deletes nothing else. Without the hook the call rejects.
- `not-damaged` means that nothing was deleted. The account is not the blocked one, another transition ran
  first, the block has another cause than the `open` hook, or the hook failed with a `StorageError`.
- A full disk, `storage_quota_exceeded`, is a `StorageError` and never counts as damage.
- Every other error of the `open` hook counts, also a failed migration. Look at `state.error` before you offer
  the deletion.
- After `delete-failed` the state is as before, and a press can try again. After `open-failed` the old data is
  gone, and the state holds the new error.

### Data of signed-out accounts

The lifecycle lists, deletes and purges the partitions of accounts that are not selected. Give it two
hooks, `countUnsentChanges` and `erase`. `dexiePartitionStorage` and `expoSqlitePartitionStorage` in the
adapter packages build both, so you can spread the result into the lifecycle options.

```ts
const lifecycle = new ScopedPersistenceLifecycle({
  ...dexiePartitionStorage<Item>({ countUnsentChanges: (store) => countOutbox(store) }),
  namespace: 'product',
  registry,
  open: openItems,
  resetUserScopedState,
});

await lifecycle.purgeSignedOutPartitions({ unusedForMs: 90 * DAY_MS });

const result = await lifecycle.deleteSignedOutPartition(profileId);
if (result.status === 'unsent-changes' && (await personAgrees(result.count))) {
  await lifecycle.deleteSignedOutPartition(profileId, { discardUnsentChanges: true });
}
```

- `listSignedOutPartitions()` returns each account's `subject`, `storeName`, `lastUsedAt` and
  `unsentChanges`. `unsentChanges` is a count, or `unreadable` with the cause.
- `deleteSignedOutPartition(subject)` refuses with `unsent-changes` or `unreadable`. Pass
  `discardUnsentChanges: true` only after the person agreed to lose those changes. It rejects only when the
  data could not be deleted. `deleted` with an `entryError` means that the data is gone and the registry
  entry stayed, for example because the storage did not answer within 5 seconds. The account stays listed
  until a later deletion or purge removes the entry.
- `purgeSignedOutPartitions({ unusedForMs })` deletes partitions without unsent changes that nobody used
  for that long. `kept` names every other one with the reason `recent`, `unsent-changes`, `unreadable` or
  `delete-failed`. An entry of `deleted` can have an `entryError` too. The purge never deletes an unreadable partition.
- The lifecycle records the time when a partition opens and when it closes, and once a day while it is
  open. After the device slept, that takes up to a minute, and a tab that the browser froze records nothing
  until it runs again. A partition from an older version has no time yet, so the first purge starts it.
- Without `countUnsentChanges` every partition is `unreadable`. Don't return 0 from the hook unless the
  product has no outbox and no drafts.
- The selected account is never listed or deleted. Another browser tab can still use an account that
  this tab signed out of, so keep `unusedForMs` at days, not minutes.
- With an `erasureMarker`, the first transition after a start deletes the partitions of accounts whose
  deletion the server confirmed and the device did not finish. This is the only deletion that does not ask about unsent changes. When the marker
  cannot be read, or the store does not answer within 5 seconds, `selectSubject` rejects and opens nothing.
- Partitions named by a custom `resolveStore` are not in the registry. The product cleans them up.

`RecordStore.list` orders immutable string IDs ascending using JavaScript string comparison. Page sizes are limited to `1..MAX_PAGE_SIZE`, and continuation cursors must be opaque to callers. Adapters should implement keyset cursors based on the last returned ID, not numeric offsets, so insertion before a cursor cannot shift later pages. `encodeRecordCursor` and `decodeRecordCursor` do that and check the prefix.

## Proving an adapter

Vitest helpers are isolated in a test-only subpath. Vitest is deliberately not a peer dependency, so it is never installed in Jest or production consumers. The subpath has no `default` export condition, so a Jest suite cannot resolve it by accident. Install Vitest in an adapter project's development dependencies before importing the subpath, then register the applicable suites:

```ts
import {
  describeImportEnvelopeContract,
  describeKeyValueContract,
  describeRecordStoreContract,
  describeSchemaMetadataContract,
  describeScopedPersistenceContract,
  describeTransactionContract,
  describeTransactionalStorageContract,
} from '@baukit/data-contracts/vitest';

const makeDatabase = () => new MyAdapter();

describeKeyValueContract(() => makeDatabase().keyValues);
describeRecordStoreContract(() => makeDatabase().records);
describeTransactionContract(makeDatabase);
describeTransactionalStorageContract(makeDatabase);
describeScopedPersistenceContract(makeNamedDatabaseAdapter);
describeSchemaMetadataContract(() => makeDatabase().schemaMetadata);
describeImportEnvelopeContract(importEnvelopeOptions);
```

Each factory must return a fresh, empty store. The record suite supplies its
own JSON-shaped `{ id, label, payload }` records. A transaction implementation
must expose a callback-scoped view and make all callback writes visible
together, or none if the callback throws/rejects. The stronger composite suite
also proves callback results, compound and write-plus-outbox-shaped atomicity,
joined reentrancy, quota normalization, close behavior, and concurrent
transaction serialization. It also starts several writes at once: they commit
together, or none is stored when one fails, and an ended transaction context
rejects with `storage_closed`. The scoped suite proves offline E→F→E record and
outbox isolation, close-before-open ordering, memory reset,
corrupt-registry blocking, server-subject checks, and terminal expiry. It also
proves that a deleted account leaves nothing in the store and that other
accounts keep their records and outbox. Its adapter factory must reopen the
same durable data for the same name. `erase(storeName)` runs the product's own
erase hook, and `remaining(storeName)` returns the names of the files or
databases that still exist, for example from `readdirSync` or
`indexedDB.databases()`. The
included `InMemoryStore` exposes `keyValues`,
`records`, `schemaMetadata`, and `refusedRows` namespaces and is itself tested by every suite.
The import-envelope suite uses caller-supplied fixtures and a fresh harness. It checks malformed
files, a write-free preview, field filtering, rollback after a halfway failure, and cursor or sync
state changes after commit.

`describeStorageDifferentialContract(makeDatabase)` runs seeded command streams of key/value,
record, batch, schema and transaction calls against `InMemoryStore` and the adapter, and fails with the
shortest stream on which they disagree. `checkStorageDifferential` from
`@baukit/data-contracts/differential` is the same check without Vitest, for a device app.

Persistence adapters and product-specific migration logic belong in product or future adapter packages. The production entry point has no runtime dependencies; only the `/vitest` subpath expects the consumer's Vitest installation.

## Profile erasure

Call `eraseProductProfile` only after explicit user confirmation. Compose
`eraseServerProfile` with `@baukit/api-runtime/erasure`,
`eraseLocalPartition` with `ScopedPersistenceLifecycle.eraseActivePartition()`,
and `signOut` with the auth client's local session cleanup.

A completed or pending receipt confirms the server profile deletion committed.
Both run local partition erasure, then sign-out. A pending receipt returns a
`pending` result so the UI can explain that sign-in account deletion is still
finishing. Its operation ID can be null when a server `profile_erased` fence
confirms the commit without exposing the operation ID.

A definite server failure or ambiguous outcome retains local data and the
session. Retry an ambiguous request with the persisted idempotency key.
Before-server hook failures remain safe diagnostic warnings. Local failures
still attempt sign-out and report both failures; a sign-out failure stays
visible. Neither cleanup failure should trigger a new server deletion.

### When the answer is missing

Pass the same `erasureMarker` to `eraseProductProfile` and to the lifecycle. It keeps one stage per account
on the device. `StoredProfileErasureMarkers` keeps them in a key-value storage such as `localStorage`, and
`InMemoryProfileErasureMarkers` is for tests.

- `asked` is stored before the request. Nobody knows yet whether the server deleted the profile, so the
  partition stays, also when the app ends here. A definite refusal takes the mark back, unless an earlier
  request already left one.
- `confirmed` is stored after a valid receipt. The next start deletes the partition before it opens one.

A stored value without a stage, such as one from an older version, reads as `asked`.

After a start with `asked`, the partition opens for its account as usual. The next answer decides: a 401
`profile_erased` deletes the partition, and an answer that names the profile takes the mark back. For the
second, pass `profileConfirmed: true` to `useSessionPersistence` once the server named the profile of this
start, or call `lifecycle.confirmProfileExists(subject)`. A profile that the app only remembers is no answer.

When nobody can sign in to that account any more, no answer comes. `hasUnansweredErasure` of
`useSessionPersistence` is true while such a partition is on the device and closed. Show it on the
signed-out page and let the person delete the data with `deleteUnansweredErasures()`. The lifecycle has the
same as `unansweredErasures` and `deleteUnansweredErasures()`. Nothing deletes these partitions after a time
limit.

### Testing what stays on the device

`accountLeftovers` from `@baukit/data-contracts/testing` lists the entries that an erased account left behind. Run it in a test after the erasure and expect an empty list:

```ts
const leftovers = await accountLeftovers({
  stores: { localStorage, sessionStorage },
  account: [profileId, subject],
  deviceKeys: ['my-app:appearance:v1', /^my-app:cache:/u],
});
expect(leftovers).toEqual([]);
```

A store is `localStorage`, `AsyncStorage`, a fake of either, or pairs of a key and a value. Pass a `Map` for a fake of Expo SecureStore, which cannot list its keys. For SQLite, pass the rows and the database names as pairs. Each finding has the `store`, the `key` and a `reason`:

- `account_in_key` and `account_in_value`: the entry names the account, as plain text, URL-encoded, escaped in JSON or as hex. A device key with such a value is a finding too.
- `unknown_key`: nobody listed the key in `deviceKeys`. A digest of the account shows up here, because the helper cannot recognise it. Delete the entry with the account, or add the key when it belongs to the device.
