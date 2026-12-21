# M-11 ClientSync

One device edits one row while it is offline, pushes the edit and pulls pages. Other writers change the row
at the server. Answers come late, get lost or get repeated.

## What maps to what

The model follows the contract of `@baukit/sync-client/conformance`. A product's adapter supplies the real
storage, so the product's own code is what a trace checks.

| Model | Code (`SyncConformanceAdapter` in `typescript/packages/sync-client/src/conformance.ts`) |
|---|---|
| `local`, `outbox` | `local.snapshot` and `outbox.listPending` |
| `Edit` | `outbox.enqueue`: one transaction writes the row and the outbox entry. `coalesce` replaces the entries that wait for the same row |
| `Submit(edits, rowOnReplay)` | `server.acceptPush`. The server takes newer edits, refuses older ones with its own row and accepts a repeated edit. With `rowOnReplay` it also answers a repeated edit with its row when that one is newer |
| `Settle` | `local.applySubmittedBatchOutcome` |
| `Fetch`, `ApplyPage` | `server.servePull`, then `local.applyPullPage`. The device can apply the same page twice |
| `Rollback` | a local transaction that failed |
| `Reset` | `fullResync.reset` |
| `ServerWrite` | `server.seed`, and for one device also an accepted push of the other one |
| `PurgeTombstone` | `fullResync.purgeTombstones` |

While an edit is pending, only a newer row of the server replaces the row on the screen. Without a pending
edit a row with the same time wins as well, because the server refused the device's edit with that time.

## Invariants

- `NoLostEdit`: an edit leaves the outbox only when the server applied it, the device recorded the refusal,
  or a later edit replaced it.
- `PendingShown`: the device never shows something older than an edit it still has to send.
- `AcceptedStays`: an edit that the server accepted does not disappear from the screen.
- `Converged`: with nothing to send and nothing to pull, the device shows the server's row.

## Configs

| Config | Expect |
|---|---|
| `ClientSync.cfg` | pass |
| `ClientSync_settle_by_row_current.cfg` | violation of `NoLostEdit`: an answer settles every edit of the row, also the one made after the push |
| `ClientSync_unguarded_page_current.cfg` | violation of `AcceptedStays`: a page pulled before the push was accepted replaces the edit |
| `ClientSync_unguarded_refusal_current.cfg` | violation of `AcceptedStays`: the row of a late refusal replaces a newer edit |
| `ClientSync_skip_pending_current.cfg` | violation of `Converged`: see below |

## A device that skips every pulled row while an edit is pending

The push is accepted and its answer is lost. Another writer changes the row. The device pulls the newer row,
leaves it out because its edit is pending, and stores the cursor. It sends the edit again, and the server
accepts the repeated edit. Now nothing is pending, the cursor is past the newer row, and the device never
shows it.

Either side can prevent that. The device can take a strictly newer row while the edit is pending, or the
server can answer a repeated edit with its newer row. The conformance case "a newer server row arrives when
the answer to a push was lost" passes for both and fails when neither does it.

## Limits

- The server's tombstone is purged only when the device has no edit to send and no open request. A device
  that keeps an edit for longer than the tombstone retention can bring a deleted row back: the server no
  longer knows the newer deletion and takes the edit as a new row.
- One row. Push order between rows is checked by the conformance cases.

## Trace validation

`traceSyncConformance` wraps a conformance adapter and writes one trace per conformance case.
`ClientSyncTrace.tla` checks each device and row on its own, see `ClientSyncTrace.project`. `Fetch` is silent,
because the adapter does not say which device a pull belongs to. The trace spec accepts a device that skips a
newer row while an edit is pending. Whether its server makes up for it is what the conformance case checks.

The paired test is `conformance.test.ts` in `typescript/packages/sync-client`, which runs every conformance
case against an in-memory device and server.

Goldens in `traces/` come from the conformance cases. The rejected ones ran with a device that has the bug in
the name, and each has a counterpart of the same schedule without it:

| Rejected | Accepted |
|---|---|
| `settle_by_row_drops_newer_edit_rejected_at_7.ndjson` | `settle_by_id_keeps_newer_edit.ndjson` |
| `old_page_replaces_accepted_edit_rejected_at_7.ndjson` | `old_page_keeps_accepted_edit.ndjson` |
| `late_refusal_replaces_newer_edit_rejected_at_8.ndjson` | `late_refusal_keeps_newer_edit.ndjson` |
