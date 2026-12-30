# `@baukit/sync-client`

`@baukit/sync-client` holds client-side mechanics that offline-capable products rebuild around a
sync loop: scheduling, transport, status, push ordering, and hybrid logical timestamps. It does
not define a sync protocol. Endpoint paths, payloads, conflict rules, and the sync engine itself
stay product-owned, as
[the offline readiness contract](../../../docs/platform/offline-readiness-contract.md) says they
must.

The root entry loads only `@baukit/type-guards`, and no React. Timers, foreground state, connectivity,
and `fetch` all arrive by injection, so the same code runs under Node, a browser, and React Native.
The optional `@baukit/sync-client/expo` entry imports `react-native` and `expo-network`; neither is
loaded by the root entry. The `@baukit/sync-client/browser` entry reads browser globals only when
`createBrowserSyncEnvironment` is called, so importing it under Node is safe.

## Hybrid logical clock

Import the clock from the root package or `@baukit/sync-client/hlc`. It uses the same integer
encoding as `baukit_sync::hlc`, so Rust and TypeScript can compare stored timestamps directly.

```ts
import { HybridLogicalClock } from '@baukit/sync-client/hlc';

const clock = await HybridLogicalClock.open('device-a', metadataStore, Date.now);
const localTimestamp = await clock.now();
const afterRemote = await clock.observe(remoteTimestamp);
const state = clock.snapshot();
```

The encoding is `wallTimeMs * 1000 + counter + 1`. The added one reserves zero as invalid. Use
`encodeHybridLogicalTimestamp`, `decodeHybridLogicalTimestamp`, and
`compareHybridLogicalTimestamps` when no stateful clock is needed. Comparison returns `null` if
either input is invalid.

JavaScript can represent integers exactly only through `Number.MAX_SAFE_INTEGER`,
`9_007_199_254_740_991`. The last valid HLC value decodes to wall time `9_007_199_254_740` and
counter `990`. Calls beyond that point reject with `HybridLogicalClockError` code
`exceeds_safe_integer` and leave committed state unchanged. Within the normal range, counter 1,000
moves the wall component forward by one millisecond and resets the counter to zero.

The device ID and physical clock are caller inputs. The module does not generate device IDs or
choose a storage system. Pass no store for an in-memory clock, or implement `HlcStorage` for product
persistence. A stored state is restored only when its device ID matches and its components form a
valid encoded timestamp. Without state the clock starts at zero, and with corrupt or foreign state at
the current physical time. Storage read and write failures reject
unchanged.

When storage is present, `now` and `observe` run in call order. A later call waits for the prior
write to finish. Failed writes do not update the snapshot and do not stop the queue. `snapshot`
therefore reports the last state committed to storage.

### A refused timestamp

The server refuses a row whose timestamp is more than a day ahead of its clock, with the code
`remote_too_far_ahead` in the rejected outcome of that row. Settle it like every actionable rejection:
move the pending change into the rejection log in one transaction, so no later run sends it again. Keep the
payload there until the user repairs or discards it. If the
server answers the whole push with a 4xx instead, `SyncTransport` throws a `SyncServerError` with
`retryable: false`. The scheduler then does not retry with a backoff, but the rows stay pending and the next
trigger or interval sends them again.

Repairing the row takes a new timestamp, and `now` alone does not give a lower one. The clock never goes
back, so after the device clock is right again it still continues from the wrong time in `hlc-state`:

1. Ask the user to correct the device clock, and wait until it is right.
2. Delete the `hlc-state` record and open the clock again. Other tabs keep their clock in memory, so
   reload them.
3. Call `observe` with the timestamp of the server's row, if the rejection carries one.
4. Stamp the change with `now` and queue it as a new change.

### Clock migration

A product with its own clock of the same encoding can switch its import to
`@baukit/sync-client/hlc`. The `open(deviceId, storage, physicalClock)` call and the `hlc-state`
record stay compatible, so no stored timestamp or state needs a rewrite. The product keeps its
IndexedDB and SQLite adapters, device ID creation, merge rules, server compare-and-swap and cursor
protocol.

## Scheduler

`SyncScheduler` takes one opaque `run()` callback and a `SyncSchedulerEnvironment`. It guarantees
a single active run: a trigger arriving mid-run joins that run instead of starting a second one.

```ts
const scheduler = new SyncScheduler(() => engine.run(), environment, { intervalMs: 60_000 });
scheduler.start();
```

`trigger()` starts a run or joins the active one. `requestFollowUp()` is what a local write calls:
if a run is already active it queues exactly one replay after that run settles, so a write made
while the engine was mid-push is never left unsent. Repeated follow-up requests still collapse
into one replay. `stop()` drops the queued replay along with the interval and subscriptions. A `start()`
while the run from before the `stop()` is still active syncs once more as soon as that run settles.

The environment reports foreground state and connectivity. The scheduler runs on start, when the
app returns to the foreground, when connectivity returns, and on the interval. It installs no
interval while backgrounded and ignores connectivity events there.

Clients that lose the backend together must not come back together. Foreground and online
triggers therefore wait a random 0 to 5 s (several signals in that window collapse into one run),
and each interval tick lands within 10% of `intervalMs`. `random` (default `Math.random`) is the
jitter source; a sample of 0 triggers recovery at once.

A failing run reaches `onError` and does not stop scheduling.

### Retry and backoff

Retries are on by default: up to 5 retries, with `SyncRateLimitError.retryAt` honoured for at most
60 s, no retry for a `SyncTransportError` whose `retryable` is false, and full jitter (1 s doubling
to 60 s) otherwise. The limit keeps a wrong date from the server, or a device clock that jumped,
from stopping the sync. `now` (default `Date.now`) is the clock for `retryAt`. The same policy is exported as
`defaultSyncRetryDelayMs(error, retryIndex, random, now)`. Pass `retry: false` to wait for the next
trigger instead.

Override `maxRetries` or `delayMs` when the product knows its error types better.
`fullJitterBackoffMs` from `@baukit/api-runtime/backoff` is the Baukit delay policy:

```ts
import { fullJitterBackoffMs } from '@baukit/api-runtime/backoff';
import { SyncRateLimitError, SyncScheduler, SyncTransportError } from '@baukit/sync-client';

const MAX_WAIT_MS = 60_000;

const scheduler = new SyncScheduler(() => engine.syncOnce(), environment, {
  retry: {
    maxRetries: 4,
    delayMs: (error, retryIndex) => {
      if (error instanceof SyncRateLimitError)
        return Math.min(MAX_WAIT_MS, Math.max(0, Date.parse(error.retryAt) - Date.now()));
      if (error instanceof SyncTransportError && !error.retryable) return null;
      return fullJitterBackoffMs(retryIndex, { baseDelayMs: 500, maxDelayMs: 30_000 });
    },
    onRetryScheduled: ({ delayMs }) => status.showRetryAt(Date.now() + delayMs),
  },
});
```

After a failed run the scheduler asks `delayMs(error, retryIndex)`. `null` means no retry. A number
is the wait in milliseconds, and `onRetryScheduled` hears about it before the wait starts. The
retry index counts from 0 and restarts after a success. After `maxRetries` retries the scheduler
waits for the next trigger. A delay that is negative or not finite, or a `delayMs` that throws,
reaches `onError` and ends the retries. A `maxRetries` that is not a non-negative integer throws a
`RangeError` from the constructor.

The wait is a one-shot timer built from the environment's `setInterval`, so no environment
changes. Any trigger during the wait ends it at once and restarts the retry index at 0: a manual
`trigger()`, the interval, returning to the foreground, or connectivity returning while in the
foreground. A follow-up request during the wait does not end it, because the retry will send the
same writes. `stop()` ends the wait without another run, and a wait that ends while the app is
backgrounded runs nothing until the app returns.

If the engine waits inside its own retry delay instead, pass `onRecoverySignal` to the scheduler
and wake that delay there. The scheduler calls it with `active` before a foreground-triggered run and with
`online` before an online-triggered run. Online recovery is reported even while the scheduler is
backgrounded, although the scheduler still waits for foreground before starting another run.
Retry wake-up belongs in this scheduler option, not in a decorated environment, because the
environment does not know whether an engine has a retry delay.

```ts
const scheduler = new SyncScheduler(() => engine.retryNow(), environment, {
  onRecoverySignal: () => engine.wakeRetryDelay(),
});
```

### Browser environment

Browser products can import an environment that maps document visibility, online events, and
intervals to the scheduler contract:

```ts
import { SyncScheduler } from '@baukit/sync-client';
import { createBrowserSyncEnvironment } from '@baukit/sync-client/browser';

const scheduler = new SyncScheduler(() => engine.retryNow(), createBrowserSyncEnvironment(), {
  onRecoverySignal: () => engine.wakeRetryDelay(),
});
```

`isActive` is true only while `document.visibilityState` is `visible`. A visibility change reports
the new active state, and an `online` event reports a connectivity wake signal. Each returned
cleanup function may be called more than once and removes its listener once.

Tests and non-browser hosts can inject `{ document, window, timers }`. Calling the factory without
injections outside a browser throws a specific missing-document or missing-window error. Importing
the entry never reads either global. The browser entry has no React, Dexie, or sync-engine import.

### Expo environment

Expo products can use the supplied environment instead of repeating AppState and network wiring:

```ts
import { SyncScheduler } from '@baukit/sync-client';
import { createExpoSyncEnvironment } from '@baukit/sync-client/expo';

const scheduler = new SyncScheduler(() => engine.run(), createExpoSyncEnvironment());
```

The environment treats only AppState `active` as foreground. On native platforms it reads the
initial state from `expo-network` and triggers in two cases. The device was offline and no longer is,
or `isInternetReachable` goes from false to true on an open connection. The second case triggers at
most once per 30 seconds.

Only `isConnected: false` is offline. `isInternetReachable` says nothing about your own server, because
Android sets it to false whenever the system cannot reach its own probe hosts. Never use it to stop a
sync. The [async README](../async/README.md#device-network-state) has the full rule.

Expo web uses the browser `online` event. Tests can pass `{ timers }` to replace `setInterval` and
`clearInterval`. `react-native` and `expo-network` are optional peers because non-Expo consumers never
import this subpath.

## Transport

The fetch-backed `SyncTransport` constructor wraps an injected `fetch` and auth header provider.
It classifies failures as follows:

- `SyncAuthError` for 401, never retryable
- `SyncPartitionMismatchError` when the body carries the configured partition-mismatch code
- `SyncRateLimitError` for 429, always retryable and carrying `retryAt` plus the raw `retryAfter`
  header
- `SyncNetworkError` when `fetch` or response-body reading fails, always retryable
- `SyncServerError` for other HTTP failures, retryable for 408 and 5xx
- `SyncPayloadCompatibilityError` when a successful response is not valid JSON, never retryable

`Retry-After` accepts integer delta seconds and HTTP dates. Missing, invalid, negative, and past
values use `now + retryAfterFallbackMs`. The default fallback is 60 seconds. Tests and products
with another policy can inject `now` and `retryAfterFallbackMs` in the fetch-backed constructor.

Every request has a deadline, `requestTimeoutMs`, 30 seconds by default (`DEFAULT_REQUEST_TIMEOUT_MS`).
It covers the fetch and the body read. When it passes, the transport aborts the request's signal
and rejects with a retryable `SyncNetworkError`, so the scheduler's next run opens a new
connection instead of waiting on a pooled one whose packets get dropped. Both constructors take
the setting. A prebuilt request function receives the deadline signal and should pass it on to
its `fetch`. A caller's own `signal` still aborts the request.

Auth headers resolve per attempt, so a token refreshed between retries is picked up. The
partition header is sent only when the caller passes a `partitionId`, and both its name and the
mismatch code are configurable. The transport never names an endpoint: callers pass the path.
`request` resolves to `unknown`, and the caller narrows it with a guard from `@baukit/type-guards`
instead of a cast.

A product API client often already owns the base URL, token refresh, authentication recovery,
response decoding, and its error policy. Pass its decoded request function instead of duplicating
that work in the transport:

```ts
const transport = new SyncTransport({
  request: apiClient.request.bind(apiClient),
  partitionHeader: 'X-Product-Profile-Id',
});

const pushed = await transport.request('/api/v1/sync/push', {
  method: 'POST',
  body: { changes },
  partitionId: profileId,
});
if (!isRecord(pushed) || !isSafeInteger(pushed.accepted)) {
  throw new SyncPayloadCompatibilityError('The push response has no accepted count.');
}
```

The request function resolves to the parsed response as `unknown` (`SyncPrebuiltRequest`), so a
product client returns `JSON.parse(body)` without inventing a type.

This mode builds the relative path, query string, JSON body, and partition header, then delegates.
The request function owns decoding and errors, which keeps the product API client's existing auth
recovery intact. Use the fetch-backed constructor when the product wants package-owned response
classification.

## Status store

`SyncStatusStore` is the observable sync status, with `subscribe`/`getSnapshot` and no state
library. It encodes rules the offline readiness contract requires and products keep getting
wrong:

- an actionable rejection outranks a transport failure, so a failed run over existing conflicts
  still reads `attention`;
- unsent work outranks a bare error, so a failed run with pending changes reads `pending`,
  not `error`;
- the first run is the initial pull; later runs are settled activity. A failed first run also ends the
  initial pull, so a retry leaves the cached data on the screen;
- a failure updates `lastAttemptAt` without changing `lastSuccessAt` or clearing `pendingCount`.

The snapshot is for showing the status. It holds what the engine reported last and never reads the local
database. `pendingCount` can be 0, and `status` can be `idle`, although a change waits, for example one that the
person made during a running sync. Before a sign-out or a deletion of local data, count the outbox in the
storage. Use the same function that you pass as `countUnsentChanges` to
[the lifecycle](../data-contracts/README.md#data-of-signed-out-accounts):

```ts
const unsent = await countOutbox(store); // not status.getSnapshot().pendingCount
if (unsent === 0 || (await personAgrees(unsent))) await signOut();
```

Call `setSyncing(attemptAt)` when an attempt starts. `setIdle(successAt)` records a successful
attempt and clears work only after the product's success predicate passes. `setFailure` accepts
machine-readable metadata with one of these kinds: `auth`, `partition_mismatch`, `rate_limited`,
`network`, `server`, `payload_compatibility`, or `local_apply`. Product copy remains in the
separate `error` field.

Rate-limit metadata contains `retryAt`. Other retryable failures can pass `retryAt` in the
`SyncFailureUpdate` argument or call `setRetrying(retryAt)`. Snapshots expose both `retrying` and
`retryAt`, so a screen can distinguish scheduled retries and rate limits from an offline state.

`refreshRevision` increments when a run ends, also after a failed one, which may have applied some
changes before it failed. `hydrate` increments it too, and `reset` sets it to 0. Compare it with
`!==`, never with `>`.
`deriveLocalStoreReadiness` compares it against what a consumer has actually rendered, which is
how a cold start avoids flashing an empty state over data that is still arriving.
`deriveInitialSyncState` maps a snapshot onto `unknown`, `syncing`, `offline-cached`,
`sync-error-cached`, or `settled`. Only a first-run `network` failure maps to `offline-cached`.
Both cached states stay through the retries that follow, until a run succeeds. Read `status` to show that
a retry runs. When no run has succeeded yet, `resumeAfterAuth` sets the state back to `unknown`.

The store is generic over its attention item and defaults to the existing
`{ entityType, entityId }` shape. This keeps one store API while allowing a product to retain the
rejection details its UI needs:

```ts
interface ProductAttention {
  objectEntityType: string;
  objectEntityId: string;
  rejections: readonly Rejection[];
}

const status = new SyncStatusStore<ProductAttention>();
status.setAttention(items, pendingCount);
```

### Refused rows in the status

A pull can bring rows that the app refuses, see
[refused rows](../data-contracts/README.md#refused-rows). They are neither a failure nor unsent work.
Call `setRefusedRows` after each pull. It changes only `refusedRows` in the snapshot, with a count for
each type and for two groups. `needsUpdate` counts rows of an unknown type or with an unreadable value, which
a newer app can read. `waiting` counts rows that miss another row or a free unique value, which an update
does not help:

```ts
status.setRefusedRows(await countRefusedRows(store.refusedRows));
```

`refusedRowTexts(refusedRows)` from `@baukit/sync-client/messages` returns the message keys of the title and
the body to show, or `undefined` when no row is refused:

```tsx
const texts = refusedRowTexts(snapshot.refusedRows);
if (texts !== undefined) return <Notice title={t(texts.title)} body={t(texts.body)} />;
```

With at least one row in `needsUpdate` that is "Some entries need an update" and a hint to update the app.
With only waiting rows it is "Some entries can't be shown yet", and that they are safe on the server. Merge
`syncMessages` into the catalog of `@baukit/localization-core`, or take `enSync`, `deSync` and `esSync`. Only
this entry needs `@baukit/localization-core`.

### Cold start

Persist both attempt and success timestamps, then hydrate with an object:

```ts
status.hydrate({
  lastAttemptAt: persisted.lastAttemptAt,
  lastSuccessAt: persisted.lastSuccessAt,
  attention: persisted.attention,
  pendingCount: await countOutbox(store), // without a number the store reports 0
  refusedRows: await countRefusedRows(store.refusedRows),
});
```

## Push batch ranking

`rankPushBatch` orders one push batch so a parent is never sent after its children.

```ts
const rank = dependencyRankByOrder(['container', 'group', 'leaf']);
const batch = rankPushBatch(pending, {
  rank,
  batchSize: 200,
  isHeldBack: (change) => hasUnsentChildren(change),
});
```

Changes are grouped by `entityType:entityId`. Each group keeps the position of its first
occurrence, so foreign-key order survives coalescing, and carries the newest change so the
request sends current data. `coveredChangeIds` lists every queued change the group settles,
because server outcomes are keyed by entity rather than by outbox row: one outcome clears all of
them.

`isHeldBack` is the other half of the rule. A parent whose required children are still unsent is
dropped from the batch rather than reordered, and retried on a later run once those children have
been accepted. Sending it now would show the server a complete parent while a required child is
missing. Held-back entities do not consume batch-size slots.

Entity names, the dependency order, and the hold-back predicate are all product inputs. Baukit
knows only that a rank exists.

## Request queue

`@baukit/sync-client/requests` is an outbox for single requests that are not synced rows. It keeps them in the
`keyValues` of a `@baukit/data-contracts` store, sends each lane in order with an idempotency key, and repeats a
request only when a second effect is impossible. It needs `@baukit/api-runtime` and `@baukit/data-contracts`,
both optional peers. The bodies lie on the device in plain text.

```ts
import { SyncScheduler } from '@baukit/sync-client';
import { createRequestQueue } from '@baukit/sync-client/requests';

const queue = createRequestQueue<{ note: Note }>({
  storage,
  partition,
  account: { subject: profileId, tokenSubject },
  currentSubject: sessionSubject,
  kinds: { note },
  repeatForMs,
});
const scheduler = new SyncScheduler(() => queue.run(), environment);
await queue.add({ kind: 'note', body: { text: 'Hello' } });
void scheduler.trigger();
void scheduler.requestFollowUp();
```

Call both after `add`. `trigger()` starts a run or ends a retry delay, but during a run it only joins it.
`requestFollowUp()` guarantees one more run after an active one, but does not end a retry delay.

`addAndSend` stores a request like `add`, tries it once and resolves with `sent` and the result, `refused` and
the error, or `kept`.

When the snapshot is `unreadable` with the reason `damaged`, ask the person and call `queue.startOver()`. It
deletes the list with all its unsent requests.

[Send single requests later](../../../docs/guide/offline-requests.md) explains the kinds, the states, the time of
a key, accounts and tabs. `@baukit/sync-client/requests/conformance` holds the cases to run on your storage.

## Payload validators

Call `validatePushOutcomeCoverage` before acknowledging any submitted change. Pass one key reader
for submitted entities and one for outcomes, then combine all accepted and rejected outcomes in
the second argument. The function throws `SyncPayloadCompatibilityError` if any submitted entity
has no outcome.

Call `validatePullPage(currentCursor, page, compare)` before following `hasMore`. Cursors are
opaque. The injected comparator defines their order. A regressing cursor, a non-finite comparison,
or `hasMore` without cursor progress throws `SyncPayloadCompatibilityError`.

`commitCursorAfterLocalTransaction` runs the supplied local transaction first. It invokes
`commitCursor` only after that promise resolves, and wraps local failures in `SyncLocalApplyError`.
This ordering prevents a failed local apply from skipping remote changes on the next pull.

## Conformance harness

`@baukit/sync-client/conformance` exports `createSyncConformanceTests`. It returns plain async test
cases and has no Vitest or Jest dependency. Register the returned cases with the runner already in
the product:

```ts
import { createSyncConformanceTests } from '@baukit/sync-client/conformance';

describe('product sync contract', () => {
  for (const testCase of createSyncConformanceTests(productAdapter)) {
    it(testCase.name, testCase.run);
  }
});
```

The adapter supplies two isolated clients and one fake server per case. It also supplies callbacks
for outbox enqueue, listing, and stable pending IDs; atomic submitted-batch settlement; atomic pull
application and cursor storage; pending-state reporting; wire encoding and decoding; and
fake-server push, pull, seeding, snapshots, and fault injection. Canonical fixture changes contain
opaque entity names, values, logical times, dependencies, and tombstones. The adapter maps them to
the product's schema and payloads.

The cases cover replay, transaction rollback, paged cursor progress, stalled and regressing
cursors, complete push outcomes, late accepted and rejected responses, stale pulls over pending
writes, pending state after failures, dependency-safe push order, two-client convergence with
a tombstone, a page pulled before an accepted push, a newer server row after a lost push answer,
refused edits of a pulled row, and two devices that edit a row with the same time. When `fullResync` is present, seven more cases cover monotonic purge horizons, cursor
zero, parent and child cleanup, pull-only rows, pending edits, rejection records, reset rollback,
reset deferral, the repeated-stale stop condition, a rebuild with more than one page of rows
below the horizon, and a resync with an unresolved refused edit. With `fullResync.swap`, five cases cover a
resync or a first load in one transaction. `wire.decodePush` must call
`validatePushOutcomeCoverage` before returning acknowledged rows. It returns decoded
`rejectedRows` when a rejection contains an authoritative server row.

`local.applySubmittedBatchOutcome` receives the exact `submitted` rows, the raw push `response`,
the decoded acknowledged rows and rejections, and any decoded rejected server rows. In one storage
transaction it must settle only pending IDs covered by that submission, record actionable
rejections, apply safe rejected rows, and perform any accepted-revision stamping. A newer pending
row for the same entity blocks an older response from replacing its local payload. Revision
stamping is product policy. The harness does not require last-writer-wins or a particular revision
type, but a stamp from an older submission must not replace the payload of a newer local write.

Settle a refused edit only together with the server's row, in the same transaction. The next pull may
not bring that row, because the cursor can already be past it. When no other edit of the row is pending, apply the
row also when the client already has its revision: the edit changed the local row, not its revision.

The pull callback must keep a pending local row when an older or equal remote revision arrives,
while committing the page cursor in the same transaction. An equal time does not settle the edit, only the
answer to its push does. The client may move the waiting edit to a later time instead. Without a pending edit it must keep a newer
local row as well: the page may be older than an edit the server accepted in the meantime. Its injected
failure must roll back both the staged row and cursor.

A strictly newer remote row under a pending edit needs care, because the cursor moves past it. Apply it, or
let the server answer the repeated push with a rejection and that row. Otherwise a lost push answer leaves
the client without the newer row for good.

### Refused rows

`refusedRows` is required. `list` returns the rows that the client keeps aside. `refuse` makes the app of
that client refuse one version of a row, for example with a `RowRefusedError` in `applyRow`. `updateApp`
ends that and changes the app version. `unknownType` is an entity type that the app reads only after
`updateApp`. Set `uniqueValueType` when a synced table has a unique column.

The cases send a refused row, an unknown type, a child before its parent, a parent on a later page than its
children and, with `uniqueValueType`, two rows that swap their values. They also check that a kept row
never replaces a newer edit, that a storage failure rolls back the page, and that a full resync clears the
kept rows.

### Traces for the ClientSync model

`traceSyncConformance(adapter, openSink)` returns an adapter that writes one trace per case. It calls
`openSink` with the number of the case. With `@baukit/trace-validation`, the traces land under
`BAUKIT_TRACE_DIR/ClientSync`, where `models/trace-check.sh` in baukit checks them:

```ts
import { createSyncConformanceTests, traceSyncConformance } from '@baukit/sync-client/conformance';
import { TraceRun, traceSinkFromEnv } from '@baukit/trace-validation';

const traced = traceSyncConformance(productAdapter, (scenario) =>
  traceSinkFromEnv(new TraceRun('product_sync', scenario)),
);

for (const testCase of createSyncConformanceTests(traced)) {
  it(testCase.name, testCase.run);
}
```

The wrapper reads the outbox and the rows through the adapter after each step, also after a swap. `outbox.pendingId` must return
the `changeId` of the enqueued change.

### Tombstone-horizon conformance

Adapters for products with finite tombstone retention set the optional `fullResync` field. Products
without it receive the original case set and need no adapter change.

`zeroCursor` is the product's explicit full-rebuild cursor. `decodeStaleCursor` maps the product's
wire error onto `{ code: 'resync_required', horizon }`. The product response must keep the code and
horizon field stable. For the HTTP 409 envelope, the source value is
`error.details.horizonRevision`.

`isResetSafe` is the production policy hook. It must not wait for a recorded refusal: the reset keeps
rejection records, and a user who never opens the conflict would never get another pull. `setResetSafe` lets the isolated test client enter a
safe or unsafe state. `reset` clears server-backed rows and refused rows and writes `zeroCursor` in one transaction,
while keeping pending mutations, rejection records, and their repairable rows. It must honor
`failAfterRows` inside that transaction so the rollback case can inspect the unchanged database.
`readResetCount` lets the suite prove that an immediate second stale response does not start a
loop.

Set `swap` when the product downloads all rows first and exchanges them in one transaction, see
[first load and full resync](../data-contracts/README.md#first-load-and-full-resync). It gets the rows of
all pages and the last cursor. The cases make edits after the download, so the callback must read the outbox
inside the transaction. They check that unsent changes stay, that a row with a rejection record gives way only to a
newer row of the server, that rows the server no longer has are gone, also in a first load after a push, and that only the server's refused rows are kept. With `failBeforeCommit` the
callback throws after its last write, and rows, refused rows, outbox and cursor must be as before.

The fake-server callbacks stay test-only. `purgeTombstones` removes the requested fixture rows and
returns the owner's current horizon. `rejectNextZeroCursor` injects a protocol violation for the
stop-condition case. Entity registration, deletion SQL, retention periods, and foreign-key order
remain in the product.

After reset, the suite submits retained pending work and pulls from zero. The full snapshot must
not overwrite a newer pending edit. It must remove server-backed parent, child, and pull-only rows
whose tombstones are no longer available.

### Resync passes

A rebuild from cursor zero is a resync pass, and while its cursor is below the purge horizon a
plain revision cursor is indistinguishable from a stale one. The server returns `horizonRevision`
with every page whose next cursor is still below the horizon. Store it with the cursor, send it back
on the next pull, and drop it on reset. The server accepts the cursor while the owner's horizon
still equals that value, so a product `TCursor` used with `fullResync` must carry it. Never copy
the horizon of a `resync_required` answer into it: that skips the rebuild and keeps stale rows.

`checkPassCursor` and `pagePassHorizon` are the same rules as `check_pass_position` and
`page_pass_horizon_at` in `baukit_sync::horizon`; `fixtures/sync/pull-pass-v1.json` holds the vectors
both test against. A plain number means a cursor past every row of that revision. For a
`(revision, id)` cursor pass `{ revision, withinRevision: true }`: at the horizon's own revision it is
still below the horizon, because the purge may have removed a tombstone with a higher id.

### Tombstone-horizon migration

Existing adapters can omit `fullResync`; their types and cases are unchanged. A product that
enables finite tombstone retention should add the callbacks as one unit. Keep its current cursor
type and HTTP envelope, decode the horizon into `SyncConformanceStaleCursor`, and replace any split
"clear rows, then set cursor" path with one local transaction before enabling these cases.
