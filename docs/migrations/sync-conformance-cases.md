# Two new cases in the sync conformance kit

`createSyncConformanceTests` of `@baukit/sync-client/conformance` returns two more cases. A product that
passes its adapter to the kit may see one of them fail after the upgrade. Both describe a state that a user
cannot leave without a full resync.

| Case | What fails it |
|---|---|
| `a page pulled before an accepted push does not bring the old row back` | `applyPullPage` writes a pulled row without comparing it with the stored one |
| `a newer server row arrives when the answer to a push was lost` | `applyPullPage` leaves out every row with a pending edit and stores the cursor, and the server accepts a repeated push without returning its newer row |

## Fix the client or the server

For the first case, compare the logical time or revision of the pulled row with the local one in the same
transaction, and keep the newer one.

For the second case, do one of these:

- While an edit is pending, let `applyPullPage` take a pulled row that is strictly newer than the edit.
- Let the server answer a repeated push with a rejection and its current row when that row is newer than the
  edit. `applySubmittedBatchOutcome` then applies the row.

In 0.46.0 the first case also fails for a server that checks revisions, because the client edits a row it has
not read. 0.47.0 corrects the case. Change nothing in the server for it.

## Write traces, optional

`traceSyncConformance(adapter, openSink)` returns an adapter that writes a trace of every case for the model
`models/ClientSync` in baukit. The README of `@baukit/sync-client` has an example.
