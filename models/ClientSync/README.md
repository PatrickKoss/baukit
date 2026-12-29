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
| `Download` | the pages of a full resync from `fullResync.zeroCursor`, read while the device still shows its old rows |
| `Swap` | `fullResync.swap`: one transaction exchanges the rows and stores the cursor of the last page. With `refuse` the app refuses the downloaded row |
| `ServerWrite` | `server.seed`, and for one device also an accepted push of the other one |
| `PurgeTombstone` | `fullResync.purgeTombstones` |

While an edit is pending, only a newer row of the server replaces the row on the screen. Without a pending
edit a row with the same time wins as well, because the server refused the device's edit with that time.

The clock of the device runs ahead of its own edits, because `HybridLogicalClock` never repeats a timestamp. It
can be behind a row of another writer. The server then refuses the edit, and the refusal brings the row back.

The app tries a kept row again with every page, and `refuse` says whether it still refuses. The code does so
only at the end of a pull. That is an `ApplyPage` with `refuse` for every earlier page. A newer row replaces the
kept one, an older row does not.

## Two ways to run a full resync

`Reset` empties the rows first, and the pages fill them again. `Download` and `Swap` leave the old rows on the
screen until the last page arrived, then one transaction exchanges them. The library supports both, so the
model has both. An old row that a device shows before the swap is not a fault: the cursor is still the old one,
so the device does not claim to be up to date.

In a trace, `local` is what the screen reads. A device that collects the pages in memory or in a table of
its own, while the old rows stay visible, logs no line for these pages and one `Swap` at the exchange. The
trace spec refuses a `Reset` line whose `local` still has the old row. A recorder that reads the collected
pages instead, and logs `Reset` and `ApplyPage` for them, describes the state of the resync. Its trace can
pass, but says nothing about what the screen showed.

A device can have a row before it has a cursor, from its own accepted push or from a push answer. The server
can delete that row and purge the tombstone before the first pull. No page names the row then. So a first
load of a store that has such a row swaps too, see `PagesSuffice`. Rows with an unsent edit or a rejection record alone
do not need it.

The swap has these rules:

- It reads the outbox inside its own transaction. An edit made during the download stays.
- A row with an unsent edit or a rejection record gives way only to a newer row of the server.
- A row that the download lacks goes, unless it has an unsent edit or a rejection record.
- The kept rows of refused pages go. Only a row that the download brought and the app refuses is kept.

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
- `NoGhostRow`: a device with nothing to send, no rejection record and nothing to pull does not show a row that
  the server deleted.

## Configs

| Config | Expect |
|---|---|
| `ClientSync.cfg` | pass, 527,365 distinct states |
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
| `ClientSync_swap_replaces_unsent_current.cfg` | violation of `PendingShown`: the swap replaces a row with an unsent edit |
| `ClientSync_swap_reads_unsent_early_current.cfg` | violation of `PendingShown`: the device reads the outbox when it starts the download, and an edit made since then is not in it |
| `ClientSync_swap_keeps_missing_row_current.cfg` | violation of `NoGhostRow`: the swap leaves a row that the download lacks |
| `ClientSync_swap_skips_refused_edit_current.cfg` | violation of `Converged`: the swap skips the downloaded row because a rejection record exists, although the server's row is newer |
| `ClientSync_first_load_in_pages_current.cfg` | violation of `NoGhostRow`: a device pushes a row, the server deletes and purges it, and the first pull reads pages |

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
- The server's tombstone is purged only when the device has no edit to send, no open request and no unfinished
  download. A device that keeps an edit for longer than the tombstone retention can bring a deleted row back:
  the server no longer knows the newer deletion and takes the edit as a new row.
- `ResyncPossible` looks at refused edits only. A hook that says no for another reason, for ever, is not modelled.
- An edit that the server accepts between the download and the swap can leave the screen until the next pull,
  because the download does not have it. Its revision is past the stored cursor, so that pull brings it back.
  `AcceptedStays` therefore starts again at a swap, as it does at a reset.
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
`ClientSyncTrace.tla` checks each device and row on its own, see `ClientSyncTrace.project`. `Fetch` and
`Download` are silent, because the adapter does not say which device a pull belongs to. The trace spec accepts a device that skips a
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
| `swap_replaces_unsent_edit_rejected_at_45.ndjson` | `swap_keeps_unsent_edit.ndjson` |
| `swap_leaves_refused_row_rejected_at_13.ndjson` | `swap_clears_refused_row.ndjson` |

The download is silent, so a `Swap` line may stand for one that began before the purge and still had the row.
Such a device has an old cursor and can pull nothing more. The rejected trace therefore ends with a pull.
