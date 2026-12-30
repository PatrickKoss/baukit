---
name: baukit-offline-sync
description: Add, change, or review product-owned offline sync using Baukit's client primitives and conformance harness. Use when working on outboxes, push and pull loops, cursors, tombstones, replay, local transactions, sync status, identity partitions, or multi-client convergence.
---

# Build product offline sync

Read `<baukit>/docs/platform/offline-readiness-contract.md`, `<baukit>/docs/guide/data-and-sync.md` and the
`@baukit/sync-client` README before changing product code. Keep entity names, payload schemas,
endpoint paths, conflict policy, storage, identity, and copy in the product.

## Partition every local store

Derive one stable local-data partition from authenticated identity. Store the outbox, pull cursor,
rejection log, and synced rows inside that partition. Reset readiness before switching identity.
Block access if the server rejects the retained partition. Never adopt a replacement identity into
an old local database.

## Keep pending state honest

Derive the pending count from durable outbox rows. Do not clear a row after sending it or receiving
an HTTP success. Decode the full response and validate one outcome per submitted entity first.
Then pass the exact submitted rows, raw response, decoded outcome, and rejected server rows to
`local.applySubmittedBatchOutcome`. Settle them in one storage transaction. Delete only pending
IDs covered by that submission, retain actionable rejections for the repair UI, and keep any newer
pending row for the same entity visible. Network, server, cancellation, and local-apply failures
leave uncertain work pending. Keep accepted-revision stamping product-owned and never let an older
stamp replace a newer local payload.

## Queue single requests

If the app only has to deliver requests later and syncs no rows, do not build an outbox. Use
`createRequestQueue` from `@baukit/sync-client/requests` and follow `<baukit>/docs/guide/offline-requests.md`.
The route must take an idempotency key. Pass `account` on as `expectedAccount` in `send` and `isApplied`, let the
errors of `@baukit/api-runtime` through, keep `repeatForMs` below the server's `forget_at`, and count the list
with `countUnsentRequests` in `countUnsentChanges`. Register `createRequestQueueConformanceTests` on the
app's real storage.

## Check the timestamps of a push

If the merge compares client timestamps, take them as `baukit_sync::hlc::ClientTimestamp` in the request and
as `HlcTimestamp` in the domain model and the store. Never pass a request value to
`HlcTimestamp::from_stored`. Answer a refused row with a rejected outcome and `HlcError::code()`, not the
whole push with a 4xx. On the client, settle `remote_too_far_ahead` as an actionable rejection and follow
"A refused timestamp" in the `@baukit/sync-client` README before stamping the change again.

## Guard pull progress

Treat cursors as opaque product values and supply an explicit comparator. Reject a cursor that
moves backwards. Reject `hasMore` when the cursor did not advance. Apply a decoded page and its
next cursor in one local transaction. Inject a failure after at least one staged row and prove the
transaction leaves both data and cursor unchanged.

One row that the app refuses must not stop the pull. Apply every page, also an empty last one, with
`applyPulledRows` from `@baukit/data-contracts` and store the cursor in the same transaction. Throw
`RowRefusedError` for an unknown type or an unreadable value, and pass `sqliteRowRefusal` or
`dexieRowRefusal` for constraints. Let every other error roll the page back. Report the returned counts,
never the rows, and pass `countRefusedRows` to `setRefusedRows` on the status store. Start a full resync when
`hasExpiredRefusedRows` is true.

## Serve the pull from one window

The server decides whether a client can miss a row. In the pull handler:

1. Call `baukit_sync::pull::open_pull_window` first in the transaction. It fixes the upper revision `hi` and
   answers `resync_required` for a cursor below the purge horizon or above the owner's counter.
2. Read each table with the owner in the `WHERE`, `revision <= hi`, `(revision, id) > (after.revision,
   after.id)`, `ORDER BY revision, id` and one shared `LIMIT`. A cursor that holds only a revision skips rows,
   because one push stamps the same revision on several rows.
3. Build the response with `baukit_sync::pull::merge_pull_page`. Do not take the highest last row across the
   tables as the cursor: a table that filled its limit earlier loses rows.

Prove it with `baukit_test::check_pull_conformance` against PostgreSQL. It uses two tables, a limit of one per
table and writes while it pages. For another number of tables use `check_pull_conformance_with` with
`PullConformanceOptions::default().with_tables(n)`, and give the adapter every table that the page merges. `<baukit>/docs/migrations/sync-pull-window.md` has the SQL and the change for
an endpoint with the old cursor.

## Make replay and deletion converge

Give each local mutation a stable replay identity. The server must accept a repeated request
without creating another row or revision. Keep tombstones in pull history long enough for every
supported client to observe deletion. Test two clients with independent outboxes, alternate pushes
and pulls, add a tombstone, and compare their complete local snapshots with the server snapshot.

Order referenced records before dependent records in each push batch. If a required child is
rejected, keep its parent incomplete or hold the parent back according to product policy. Do not
hide the rejection or report the group as synced.

## Handle finite tombstone retention

If the server purges tombstones, keep a monotonic purge horizon for each stable owner. Accept cursor
zero as a full-rebuild request. Return `resync_required` with `details.horizonRevision` when a
nonzero cursor is below the horizon. Use HTTP 409 for this response. Do not include owner identity,
table names, or deleted row data in that error.

Ask a product hook whether reset is safe before changing local state. A deferred reset changes
nothing and does not count as sync success. When safe, use one local transaction to clear
server-backed rows and refused rows and store cursor zero. Preserve pending mutations, explicit rejection records,
and the local rows needed to send or repair them. Clear child rows before parents when the schema
requires it, and include pull-only rows in the reset.

When all rows fit in memory and the device already shows rows, prefer a swap: download all pages, then
exchange the rows in one transaction with `list({ prefix })`, `deleteMany` and `putMany`. Read the outbox
inside that transaction. Write the pages of a first load into an empty store as they arrive.

After reset, reconcile pending work and pull from cursor zero. Keep a newer pending local edit over
the rebuilt snapshot. If that cursor-zero request also returns `resync_required`, stop with a
payload-compatibility failure. Never reset or retry in a loop.

Purge old tombstones in the product's maintenance run, as `<baukit>/docs/guide/jobs.md` describes under "One
run for every purge". `baukit check maintenance` fails on a synced table that no purge covers.

## Wire the conformance harness

Import `createSyncConformanceTests` from `@baukit/sync-client/conformance`. Implement its adapter
with the product's real outbox operations, transaction and cursor code, pending-state reader, and
wire codecs. Supply a deterministic fake server with paged pulls and the requested fault controls.
Create two fresh clients in the same identity partition for every case.

Implement `refusedRows` with the product's real store. Set `uniqueValueType` when a synced table has a
unique column, so the suite swaps two values.

For finite tombstone retention, also implement the optional `fullResync` callbacks. Map the wire
error with `decodeStaleCursor`, route `isResetSafe` through the product policy, and make `reset`
exercise the production transaction. Implement `swap` too when the product swaps the rows. The fake server
must support `purgeTombstones` and one `rejectNextZeroCursor` fault. Omit `fullResync` for products that retain tombstones indefinitely.

Return authoritative rejected rows from `wire.decodePush`. The atomic submitted-batch callback
must handle accepted and rejected late responses. The pull callback must skip an older or equal
remote row while a local write is pending, but it still commits the page cursor atomically. Map
`outbox.pendingId` to the store's stable pending-row identity so the suite can check which row
survived.

Register each returned `{ name, run }` case with Vitest or Jest. Do not copy the cases into the
product. Run the full product format, typecheck, lint, unit, and integration gates after the
conformance cases pass.
