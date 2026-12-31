# M-26 ClientSyncBase

One device edits one row offline, and the server decides each edit by the revision the device saw. It accepts the edit
only while the row still has that revision. Otherwise it answers with a conflict and its own version. Use this
model for a server with `If-Match` or a base revision in the push. [ClientSync](../ClientSync/README.md) has the server that compares logical times.

## What maps to what

| Model | Code |
|---|---|
| `base` | `acknowledgedRevision` of `createRevisionedWriteQueue` (`typescript/packages/data-contracts/src/revisioned-writes.ts`): the revision of the version below the edits on the screen |
| `sent` | the write in flight, or `uncertain` after its outcome got lost |
| `next` | `unsent`: the edits made since then, combined into one |
| `Edit` | `enqueue` |
| `Submit` | `flush`, and `retry` for an edit that was sent before. The server compares the revision, as `ensure_current_revision` in `rust/crates/baukit-http/src/precondition.rs` does |
| `Settle` | the `accepted` result, or a `conflict` result together with the `reset` that ends it. With `both` the waiting edit goes into the same conflict, as in the queue. Without it the device sends the edit with its old base, and the server refuses it |
| `Edit` after a conflict | `reset` to the server's revision and `enqueue`, when the user keeps the own value |
| `held` | the newest version the device has stored, also while an edit hides it |
| `Fetch`, `ApplyPage` | one pull page. The device can apply the same page twice |
| `ServerWrite` | a write of another device or user |

The model names a version by its revision. It has no logical times, and a deletion is a version like any other.

## Rules for a client

- Send one edit of a row at a time. A newer edit waits, and it may replace only an edit that was never sent.
- A base is the revision the author saw. It is not the cursor of the last pull, and no page and no conflict moves it while
  an edit waits. Only the accepted answer to the edit before moves it.
- A page that arrives while an edit waits is stored beside it, because the cursor moves past it.
- A repeated edit has its id, and the server answers it with the revision of the first time.

## Invariants

- `NoOverwrite`: no edit replaced a version of another writer that its author had not seen. This is the lost update.
- `NoFalseConflict`: an edit with a conflict is not at the server, and another writer did write a version that its author had
  not seen.
- `NoLostEdit`: an edit leaves the device only when the server applied it, when the conflict is on record, or when a
  later edit replaced it.
- `ReplacedUnsent`: an edit that a later one replaced never reached the server.
- `AcceptedStays`: a settled edit stays on the screen until a newer version comes.
- `Converged`: with nothing to send and nothing to pull, the device shows the server's version.

## Configs

Each `_current` config checks the one invariant that must catch its design.

| Config | Expect |
|---|---|
| `ClientSyncBase.cfg` | pass, 251,354 distinct states |
| `ClientSyncBase_server_ignores_base_current.cfg` | violation of `NoOverwrite`: the server accepts every edit |
| `ClientSyncBase_base_is_cursor_current.cfg` | violation of `NoOverwrite`: the device sends the cursor of its last pull as the base |
| `ClientSyncBase_page_moves_base_current.cfg` | violation of `NoOverwrite`: a page moves the base of an edit that waits |
| `ClientSyncBase_conflict_moves_base_current.cfg` | violation of `NoOverwrite`: after a conflict the waiting edit goes out on the server's version, which its author did not see |
| `ClientSyncBase_accept_keeps_base_current.cfg` | violation of `NoFalseConflict`: the waiting edit keeps the old base after the edit before it was accepted |
| `ClientSyncBase_replay_is_conflict_current.cfg` | violation of `NoFalseConflict`: the server does not know a repeated edit and answers with a conflict |
| `ClientSyncBase_edit_replaces_sent_current.cfg` | violation of `ReplacedUnsent`: a new edit replaces one that the server may have applied |
| `ClientSyncBase_settle_by_row_current.cfg` | violation of `NoLostEdit`: an answer settles every edit of the row |
| `ClientSyncBase_conflict_without_row_current.cfg` | violation of `Converged`: the device drops the version that came with the conflict |
| `ClientSyncBase_page_is_dropped_current.cfg` | violation of `Converged`: the device drops a page that arrives while an edit waits, and stores its cursor |
| `ClientSyncBase_unguarded_page_current.cfg` | violation of `AcceptedStays`: a page pulled before the edit was accepted takes the edit off the screen |

## Trace validation

`revisioned-writes-trace.property.test.ts` in `@baukit/data-contracts` gives random commands to the real queue. A small
server in the test decides each write by its base revision and knows an edit that comes again. The run has lost answers
with a retry, several edits behind one in flight, writes of another device, and conflicts with and without a waiting edit.

Each line has `base`, `sent`, `next` and `conflict` from the snapshot of the queue. The snapshot does not name the value
in flight. While the status is `writing`, `sent` is therefore the value of the last request that the queue gave to `write`.

After a conflict the queue keeps its old base and collects edits until the product calls `reset`. The model has one step
for this. `ClientSyncBaseTrace.tla` takes it at the `Reset` line, and at the `Conflict` line only the queue's own
fields may change. An edit in between waits behind the refused one and goes into the same conflict.

The rejected goldens come from a queue with the bug in the name, on the same commands as the accepted one:

| Rejected | Accepted |
|---|---|
| `waiting_edit_keeps_old_base_rejected_at_4.ndjson` | `waiting_edit_takes_accepted_base.ndjson` |
| `conflict_moves_base_rejected_at_5.ndjson` | `conflict_stops_waiting_edit.ndjson` |
| `edit_replaces_sent_rejected_at_4.ndjson` | `lost_answer_repeats_sent_edit.ndjson` |

## Not covered

- Traces of `Fetch` and `ApplyPage`. The write queue has no pull pages, and no trace checks a device that pulls.
- A request that gets lost before the server decides. `Submit` always has a decision, so the traces lose only answers.
- `rejected` results, `cancel`, and a switch to another account or document.
- A full resync and the purge of tombstones, see ClientSync.
- More than one row, and a server that merges fields instead of refusing the edit.
