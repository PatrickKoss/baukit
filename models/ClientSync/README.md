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
| `kept` | `refusedRows.list`: the row that the app refused, stored in the transaction that moves the cursor |
| `refuse` in `ApplyPage` and `Settle` | the app refuses the row, for example because its parent is missing or its type is unknown |
| `Rollback` | a local transaction that failed |
| `Reset`, `ResetSafe` | `fullResync.reset`, and `fullResync.isResetSafe`, the hook with which a product defers a reset |
| `ServerWrite` | `server.seed`, and for one device also an accepted push of the other one |
| `PurgeTombstone` | `fullResync.purgeTombstones` |

While an edit is pending, only a newer row of the server replaces the row on the screen. Without a pending
edit a row with the same time wins as well, because the server refused the device's edit with that time.

The clock of the device runs ahead of its own edits, because `HybridLogicalClock` never repeats a timestamp. It
can be behind a row of another writer. The server then refuses the edit, and the refusal brings the row back.

The app tries a kept row again with every page, and `refuse` says whether it still refuses. The code does so
only at the end of a pull. That is an `ApplyPage` with `refuse` for every earlier page. A newer row replaces the
kept one, an older row does not.

## Invariants

- `NoLostEdit`: an edit leaves the outbox only when the server applied it, the device recorded the refusal,
  or a later edit replaced it.
- `PendingShown`: the device shows an edit it still has to send, or something newer. Another row with the
  same time is not newer.
- `AcceptedStays`: an edit that the server accepted does not disappear from the screen.
- `Converged`: with nothing to send and nothing to pull, the device shows the server's row, or it
  kept that row because the app refused it.
- `ResyncPossible`: a device with a cursor behind the purge and nothing to send may reset. The server refuses
  its pulls, so without the reset it never gets another row.
- `PullMovesOn`: the device can apply every page, also when the app refuses the row.
- `NoGhost`: a row that the server deleted and purged is not kept, so no later retry brings it back.

## Configs

| Config | Expect |
|---|---|
| `ClientSync.cfg` | pass, 81,653 distinct states |
| `ClientSync_settle_by_row_current.cfg` | violation of `NoLostEdit`: an answer settles every edit of the row, also the one made after the push |
| `ClientSync_unguarded_page_current.cfg` | violation of `AcceptedStays`: a page pulled before the push was accepted replaces the edit |
| `ClientSync_unguarded_refusal_current.cfg` | violation of `AcceptedStays`: the row of a late refusal replaces a newer edit |
| `ClientSync_skip_pending_current.cfg` | violation of `Converged`: see below |
| `ClientSync_refusal_without_row_current.cfg` | violation of `Converged`: the device settles a refused edit, leaves the row of the server out and keeps showing its edit |
| `ClientSync_newer_revision_only_current.cfg` | violation of `Converged`: the device takes the row of a refusal only at a newer revision than the one it pulled. An edit from a clock behind that row stays on the screen |
| `ClientSync_refusal_blocks_reset_current.cfg` | violation of `ResyncPossible`: the hook defers the reset as long as a refused edit is on record, and that record stays |
| `ClientSync_refused_row_stops_page_current.cfg` | violation of `PullMovesOn`: a row that the app refuses fails the page, so the device never gets past it |
| `ClientSync_cursor_before_refused_row_current.cfg` | violation of `Converged`: the cursor moves on and the refused row is stored nowhere |
| `ClientSync_refused_row_overwrites_current.cfg` | violation of `PendingShown`: a kept row that is tried again replaces a newer edit |
| `ClientSync_equal_page_replaces_edit_current.cfg` | violation of `PendingShown`: a page with a row of the same time replaces the edit before the server answered it |
| `ClientSync_reset_leaves_refused_row_current.cfg` | violation of `NoGhost`: a full resync leaves the kept row, and the server has deleted that row since |

## A device that skips every pulled row while an edit is pending

The push is accepted and its answer is lost. Another writer changes the row. The device pulls the newer row,
leaves it out because its edit is pending, and stores the cursor. It sends the edit again, and the server
accepts the repeated edit. Now nothing is pending, the cursor is past the newer row, and the device never
shows it.

Either side can prevent that. The device can take a strictly newer row while the edit is pending, or the
server can answer a repeated edit with its newer row. The conformance case "a newer server row arrives when
the answer to a push was lost" passes for both and fails when neither does it.

## Limits

- A device may move a waiting edit to a later time when a page brings a row with the same time, so that the
  server takes the edit. The conformance case for equal times passes for it. The model has no step that changes
  the time of a waiting edit, so the trace of that case is rejected at its `ApplyPage`.
- The server's tombstone is purged only when the device has no edit to send and no open request. A device
  that keeps an edit for longer than the tombstone retention can bring a deleted row back: the server no
  longer knows the newer deletion and takes the edit as a new row.
- A device with a kept row has a cursor above zero when the tombstone is purged. A row that a push answer
  brought before the first pull ever, and that the server purged before that pull, is not modelled.
- `ResyncPossible` looks at refused edits only. A hook that says no for another reason, for ever, is not modelled.
- A full resync that swaps all rows in one transaction. The conformance cases check it, and their traces end at
  a swap that commits. One that fails is a `Rollback`.
- One row. Push order between rows is checked by the conformance cases.

## What `pending` means for a product's own recorder

`pending` is the content of `outbox` after the event: every edit whose answer the device has not settled yet.
An edit leaves it with `Settle` or when a later edit replaces it, never with `ApplyPage`. The model has no dirty
mark. A device may store the answer of a push, clear the mark while it applies a page, and settle the answer
afterwards. Its `pending` is then the dirty edits plus the edits of the stored answer, without the ones a later
edit replaced. Three conditions belong to that:

- The answer is stored before the page clears the mark, and a restart settles it. If the page clears the mark
  while no answer is stored, the edit can be lost, which breaks `NoLostEdit`.
- Until the settle, a page merges with the rule for a pending edit, so only a newer row wins.
- The recorder reads the stored answer back from the device's storage. A recorder that takes the edits from the
  arguments of the settle call logs them even when the device dropped the answer.

To check the recorder, let the page's write drop the stored answer. The trace of that run has to be rejected.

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
| `refused_answer_is_dropped_rejected_at_8.ndjson` | `refused_answer_is_kept.ndjson` |
| `reset_leaves_refused_row_rejected_at_8.ndjson` | `reset_clears_refused_row.ndjson` |
| `equal_page_replaces_edit_rejected_at_10.ndjson` | `equal_page_keeps_edit.ndjson` |
