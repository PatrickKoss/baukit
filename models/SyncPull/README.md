# M-01 SyncPull

A paged sync pull for one owner against concurrent writers and tombstone purge. Settles F-06 and F-07.

## What maps to what

| Model | Code |
|---|---|
| `counter`, writers commit in revision order | `sync_revisions` row, `baukit-sync/src/revision.rs` (`UPDATE ... RETURNING` holds the row lock until commit) |
| `WriteSameRev` | one revision stamped on every row of a push, all live or all tombstones (`baukit-sync/src/lib.rs` example, F-06) |
| `WriteRevs`, `WriteCross` | one transaction that takes several revisions, for example one per record. `WriteCross` is the case of two tables and two revisions (F-07) |
| `Purge` | `purge_tombstones` and `raise_horizons` (`baukit-sync/src/purge.rs`); it locks `sync_revisions` `FOR UPDATE`, so it waits for an open pull |
| `Erase` | the product's account erasure (`PostgresProfileErasure` in the template); it locks the owner's `sync_revisions` row `FOR UPDATE`, deletes the rows and raises counter and horizon to one new revision |
| `Begin` | `open_pull_window` (`FOR KEY SHARE` plus `check_pass_position` in `horizon.rs`); resync on a cursor below the horizon or inside its revision |
| `ReadTable` | one `SELECT ... WHERE revision > $cursor ORDER BY revision LIMIT n` per table (`baukit-sync/README.md` pull example) |
| `Finish` | commit, then the client stores the largest revision it saw |
| `Abort` | a pull transaction that fails after `open_pull_window`, for example when its database goes away; it rolls back and the client keeps its cursor |

Writers are one interleaving of atomic commits: per-owner revisions serialize them, so two writers add
nothing a single nondeterministic writer does not.

Fixed design (`Design = "fixed"`): `Begin` reads the high-water mark `hi` first, every query filters
`revision <= hi` and uses a `(revision, id)` tuple cursor, and the client applies only the smallest key
across tables (a merged page), or jumps to `(hi, max id)` when nothing is left.

`Next` has `WriteCross` and no longer transaction. With one row, or two live rows, per revision, `WriteRevs` ends in the
state that one `WriteOne` or `WriteSameRev` per revision reaches when no pull step runs between them. TLC and the
inductive invariant already cover those steps.

## Invariants

- `NoLostUpdate`: with no pull open, every row whose `(revision, id)` is at or below the cursor is in the
  replica at that version.
- `NoResurrection`: a purged row is never live in a replica whose cursor the guard accepts.
- `HorizonSafety`: no purge raises the horizon above the cursor of an open pull.

## Configs

| Config | Expect | Constants |
|---|---|---|
| `SyncPull.cfg` | pass, with `ResyncCompletes` | fixed, RC, paged, same-revision writes on, `PassHorizon` on |
| `SyncPull_page2_fixed.cfg` | pass, with `ResyncCompletes` | as `SyncPull.cfg` with `PageSize = 2`, rows 1 to 4, table by parity |
| `SyncPull_resync_current.cfg` | violation (`ResyncCompletes`) | as `SyncPull.cfg` with `PassHorizon` off |
| `SyncPull_current.cfg` | violation (F-06) | current, RC, paged, same-revision writes on |
| `SyncPull_crossTable_current.cfg` | violation (F-07) | current, RC, unpaged, same-revision writes off |

Rows 1 to 3 (row 3 in table 2), revisions up to 3, page size 1, unless the table says otherwise.

Every config sets `Tables = {1, 2}`. The trace spec sets `Tables` to the table ids its trace names in a
write or a read, so a product with one syncable table pulls one table a page.

## Counterexamples on today's code

F-06 (`SyncPull_current.cfg`, `NoLostUpdate`): one push stamps revision 1 on rows 1 and 2. The pull asks
table 1 for `revision > 0 LIMIT 1` and gets row 1. The client stores cursor 1. Row 2 is at revision 1, so
`revision > 1` never returns it.

F-07 (`SyncPull_crossTable_current.cfg`, `NoLostUpdate`): row 1 is written at revision 1. The pull reads
table 1 and gets row 1. A writer then commits row 1 at revision 2 and row 3 (table 2) at revision 3. Under
READ COMMITTED the pull's next statement reads table 2 and sees revision 3. The client stores cursor 3 and
never sees row 1 at revision 2.

With `Paged = TRUE` and same-revision writes off, TLC also finds a third loss: with one `LIMIT` per table and
a cursor set to the largest revision across tables, a full page in table 1 plus a higher revision in table 2
skips the rest of table 1. The fixed design's merged page avoids it.

## Paired test

P-11 (sync state machine on Postgres) runs the same actions against the real tables at RC and RR and checks
that the replica equals the reference after a full pull.

## Trace validation

`SyncPullTrace.tla` checks a trace of one owner against the fixed design (`SyncPullTrace.cfg`, the `LIMIT` each `ReadTable` logs,
same-revision writes on). Nothing is silent: every write, purge and pull step logs a line. Three things
differ from `SyncPull.cfg`, besides the page size:

- The isolation level is chosen per pull. `Begin` logs it, the trace spec keeps it in `iso`, and the cfg
  replaces `View` with `TraceView`, which reads `snap` under `RR` and `srv` under `RC`. It also replaces
  `Snapshot` with `TraceSnapshot`, because the model keeps a snapshot only with `Isolation = "RR"`.
- Rows are `1..512` (`RowBound`). TLC evaluates a constant that a cfg replaces with a definition at every
  use, so the bound is a literal instead of the largest row in the trace. `MaxId` is 512, the row number
  that stands for `Uuid::max()` in a drained cursor.
- A row's table is its parity (`TraceTableOf`). The queries sort by revision, then id, so a row number has to
  follow the id order only against the other row of the same write.

### Emission points

baukit-sync has the building blocks of a pull (`next_revision`, `open_pull_window`, `merge_pull_page`,
`purge_tombstones`), and the product writes the rows and the per-table queries. `baukit_sync::trace::SyncTrace`
wraps the crate's steps and takes the product's as calls, and its `lines` module is the only code that writes
SyncPull lines. `tests/pull_trace.rs` uses the same `SyncTrace`. Without the `trace-validation` feature each
method only runs the step it wraps.

`SyncTrace` numbers an owner's rows in the order it first sees their ids, skipping one number when needed so
the parity names the table. Ids may arrive in any order, as they do when two requests of one owner create rows at
once. Two rows of one write that are numbered against their id order, a third table, or more than 511 rows stop
that owner's lines, and `SyncTrace::finish` returns the first such error. The model starts without rows, so it
rejects the first `Begin` of a process that did not see the owner's earlier writes, for example after a restart. Every line carries `args.owner`. A trace from
`SyncTrace::for_client(device)` also puts `args.client` on `Begin`, `ReadTable`, `ReadRow`, `Finish` and `Abort`.
`SyncPullTrace.project` reads `owner client`: the trace splits by owner, then each owner splits by client,
and the owner's writes and purges, which carry no client, go into every client's part. Each part is then
one client against the owner's whole server history, which is what the model describes. The split is sound
because the model's client state (cursor, replica, pass) belongs to one device and devices share nothing
but the server rows, and a pull's reads never change those rows. Without `client` an owner stays one part,
so traces from one device and the golden traces check as before. `ReadTable` logs the query's `LIMIT` and row count, and one
`ReadRow` line follows per returned row, so a trace matches at any page size. The trace spec keeps the rows without
a `ReadRow` line in `unread`. Each `ReadRow` must be the smallest of them in key order, and the next `ReadTable`,
`Finish` or `Abort` needs `unread` to be empty. A trace that ends inside a pull may end before the last rows are named.

`WriteOne`, `WriteSameRev`, `WriteRevs` and `Purge` follow a database commit. `Erase` and `Finish` come before theirs, while the transaction still holds the lock that orders it against other pulls. A write's counter `UPDATE` does not conflict with the pull guard's `FOR KEY SHARE`, so `SyncTrace::commit_write` and `commit_writes` commit and log under an in-process lock that `open_pull_window` also holds across the guard and `Begin`: a pull's `hi` and its `Begin` line then sit on the same side of every write. The lock exists only with the `trace-validation` feature. They are logged only by
`SyncTrace::committed_writes` and by the purge's `committed` step in `trace.rs`.

| Event | Model action | Logged by | `args` | `state` |
|---|---|---|---|---|
| `WriteOne` | `WriteOne(row, live)` | `commit_write` (or `committed_write`) with one row, after the write transaction commits | `live`, `owner`, `row`, `table` | `counter` (the revision `next_revision` returned) |
| `WriteSameRev` | `WriteSameRev(row1, row2, TRUE)` | `committed_write` with two live rows, `row1 < row2` | `owner`, `row1`, `row2`, `table1`, `table2` | `counter` |
| `WriteRevs` | `WriteRevs(last, count)`, where `last` is computed from the lists | `commit_writes` (or `committed_writes`) with two or more revisions. Entry `i` of each list is one stamped row, in the order of the transaction | `live`, `owner`, `revs`, `rows`, `tables` | `counter` (the last revision) |
| `Purge` | `Purge(row)` | `SyncTrace::purge_tombstones`, after each batch commits, once per removed tombstone in revision order; owners the trace never saw are skipped | `owner`, `row` | `horizon` on the owner's last line of the batch |
| `Erase` | `Erase` | `SyncTrace::erased`, inside the account erasure's transaction after it locked the owner's `sync_revisions` row `FOR UPDATE`; owners the trace never saw are skipped | `owner` | `counter`, `horizon` (both the retired revision) |
| `Begin` | `Begin` | `SyncTrace::open_pull_window`; `resync` is true when it returned `ResyncRequired` | `isolation` (`RC` or `RR`), `owner`, `resync` | `hi` (the window's `hi`) unless resync |
| `ReadTable` | `ReadTable(table)` with `Limit` replaced by `TraceLimit`, the logged `limit` | `table_read` after each windowed table query | `limit`, `owner`, `rows` (how many the query returned), `table` | none |
| `ReadRow` | none; checks that the row is the next one of the last query, at that version | `table_read`, once per returned row in key order | `owner`, `row`, `table` | `live`, `rev` |
| `Finish` | `Finish` | `page_served` after `merge_pull_page`, before the pull commits | `drained` (`more` is false), `owner` | `cursor_rev`, `pass` (the page's `horizonRevision`, -1 for none), and `cursor_row` unless drained |
| `Abort` | `Abort` | `pull_failed` when a statement after `Begin` fails, before the transaction rolls back | `owner` | none |

A transaction with several revisions is one line, because its revisions commit together. One line per revision would
let the trace of a pull that saw half a transaction pass. `revs` must continue the counter without a gap. A row may occur at more than one
revision, and its last stamp counts.

### Paired test

`sync_pull_trace_replica_matches_reference` (`tests/pull_trace.rs`) is P-11 in model shape. It runs eight
seeds of 40 steps and only takes the steps the model has: one-row writes (live or tombstone), two live rows
at one revision, purges between pulls, and pulls with page size 1, 3 or 50 at `RC` or `RR`, where a writer may commit
between the two table reads. P-11 itself also writes three rows per revision, mixes tombstones into
multi-row writes and pages two rows at a time; the model has none of those. After every
full pull the replica must equal the reference, as in P-11. With `--features trace-validation` and
`BAUKIT_TRACE_DIR` set, each seed writes `SyncPull/pull_trace-<seed>.ndjson`, and `make model-traces`
checks all eight. `sync_pull_v7_ids_trace_matches_the_model` runs the same machine with `Uuid::now_v7()` ids
and writes `SyncPull/pull_v7-<seed>.ndjson`. `sync_pull_trace_pages_of_three_match_the_model` and
`sync_pull_trace_pages_of_fifty_match_the_model` run it with `LIMIT 3` and `LIMIT 50` and write
`SyncPull/pull_trace_page3-<seed>.ndjson` and `pull_trace_page50-<seed>.ndjson`.
`sync_pull_trace_erases_match_the_model` also deletes every row of the owner now and then, as an erasure does,
and writes `SyncPull/pull_erase-<seed>.ndjson`. The device then has to resync.
`sync_pull_trace_several_revisions_match_the_model` takes up to three revisions in one write transaction, may stamp a
row more than once, and writes `SyncPull/pull_revisions-<seed>.ndjson`.

The model's `PageSize` constant is the `LIMIT` of the fixed design. `ReadTable` returns the `PageSize`
smallest keys of a table, and `Finish` cuts the page at the smallest last key of the tables that filled
their page, as `merge_pull_page` does. `SyncPull.cfg` checks page size 1 with three rows.
`SyncPull_page2_fixed.cfg` checks page size 2 with four rows split by parity (`ParityTableOf`), so both
tables can fill; `check.sh` runs every `<Name>_*_fixed.cfg` as a config that must pass. With two rows per table a
full page has nothing after it, so this config cannot show the highest-cut revert; the page-3 trace below
does.

Reverting the merged-page fix in `merge_pull_page` (cutting at the highest last position across full tables
instead of the lowest) fails the test's replica assertion on seed 1, and trace validation rejects the same
trace at the `Finish` on line 165: the logged cursor is past the smaller row the model applies. At page
size 3 the same revert fails seed 1 of `sync_pull_trace_pages_of_three_match_the_model`, and trace
validation rejects its `Finish` on line 129. The page-50 run never fills a page in 40 steps, so it passes
with the revert too; it shows that a realistic page size matches, and the page-3 run is the one that
catches the revert.

### Golden traces

| File | Expect | Shows |
|---|---|---|
| `traces/same_revision_paged.ndjson` | accepted | two rows at one revision, paged one at a time with the tuple cursor |
| `traces/revision_only_cursor_skips_row_rejected_at_8.ndjson` | rejected at 8 | F-06: the second page comes back empty, as with a revision-only cursor |
| `traces/repeatable_read_snapshot.ndjson` | accepted | a write commits between the table reads; the `RR` pull still sees the old version |
| `traces/read_committed_sees_old_version_rejected_at_7.ndjson` | rejected at 7 | the same run at `RC`: the newer version is above `hi`, so the old one cannot come back |
| `traces/returned_row_not_named_rejected_at_4.ndjson` | rejected at 4 | the first query returned a row and no `ReadRow` line names it |
| `traces/returned_row_named_twice_rejected_at_5.ndjson` | rejected at 5 | one returned row has two `ReadRow` lines |
| `traces/returned_rows_out_of_order_rejected_at_4.ndjson` | rejected at 4 | the query returned two rows and the larger key comes first |
| `traces/purge_forces_resync.ndjson` | accepted | a purge raises the horizon past the cursor, the next pull resyncs |
| `traces/stale_cursor_skips_resync_rejected_at_10.ndjson` | rejected at 10 | the pull after the purge is served without a resync |
| `traces/misspelled_state_key_invalid_at_2.ndjson` | invalid at 2 | `high` for `hi` |
| `traces/pull_trace_seed1_highest_cut_rejected_at_165.ndjson` | rejected at 165 | the first 165 lines of seed 1 with the merged-page fix reverted |
| `traces/pull_trace_page3_seed1_highest_cut_rejected_at_129.ndjson` | rejected at 129 | the first 129 lines of page-3 seed 1 with the merged-page fix reverted |
| `traces/process_without_earlier_writes_rejected_at_1.ndjson` | rejected at 1 | a restarted process pulls for an owner whose 8 writes it did not log |
| `traces/pull_fails_after_begin.ndjson` | accepted | a pull fails after `Begin`, logs `Abort`, and the next pull starts from the old cursor |
| `traces/failed_pull_without_abort_rejected_at_10.ndjson` | rejected at 10 | the same run without the `Abort` line: the next `Begin` finds a pull still open |
| `traces/aborted_pull_moves_cursor_rejected_at_12.ndjson` | rejected at 12 | after the `Abort` the next pull reads as if the failed pull had moved the cursor |
| `traces/several_revisions_in_one_write.ndjson` | accepted | one transaction takes three revisions, stamps one row twice and two rows at one revision; one row per page |
| `traces/pull_between_two_revisions_of_one_write_rejected_at_2.ndjson` | rejected at 2 | a pull whose `hi` lies between two revisions of one transaction |
| `traces/write_skips_a_revision_rejected_at_2.ndjson` | rejected at 2 | the second transaction starts one revision too late, so a write has no line |

### Failed pulls

A pull's table query can fail after `Begin`, for example when the PostgreSQL primary goes away in a
failover. The client gets an error and pulls again from the cursor it kept. Without a line for the
failure the next `Begin` finds the pull still open, and trace validation rejects it, as the
`postgres-failover` platform e2e test showed.

`Abort` takes an open pull back to idle and drops what it read. Cursor, replica and pass stay as the
client holds them; a pull from cursor 0 carried no pass, so `Abort` restores `NoPass` there. `Abort`
needs `~quiet` like the writers, so `ResyncCompletes` still holds: failures stop when the system
quiesces. `IndInv` stays inductive with `Abort` in `Next`.

Two failures still have no line. Neither is a safety gap. A pull changes no server row, so a
client that drops a pull's result is in a state the model reaches when that pull never ran: the
same cursor, replica and pass, against whatever the writers and purges did meanwhile. The model
checks that state, and `Begin` resyncs it when a purge moved the horizon past the cursor. Both
cases make trace validation reject a correct run, and they need no model change.

- A commit that fails after `Finish` was logged. `page_served` logs `Finish` before the commit, so
  the line holds the lock that orders it against a purge. A pull is read-only, so its commit fails
  only when the connection does. The client gets an error and keeps its old cursor, while the trace
  spec has moved its cursor. The next pull reads rows the model already applied, and the trace is
  rejected at the first read that returns a row the model's cursor has passed. A response lost after
  a good commit does the same to the client, and no server-side line can see that.
- A purge or an erasure that commits while a failed-over primary's connection is dead. `Abort` comes
  before the rollback, while the guard's `FOR KEY SHARE` still orders the pull against a purge or an
  erasure. When the connection is gone, the server dropped that lock with it, so a purge of the same
  owner can commit before the server sees the failed query and logs `Abort`. The trace then shows a
  `Purge` during an open pull, which the model's `Purge` forbids. The pull returned nothing, so the
  client keeps its cursor, and the next `Begin` sees the raised horizon. It needs a tombstone of the
  same owner past its cutoff in that window. An erasure in the window shows the same way.

A trace from a failover test can therefore be rejected without a fault in the code. Read such a
rejection against these two cases before you change the model.

`sync_pull_trace_failed_pulls_match_the_model` (`tests/pull_trace.rs`) fails one pull in four before one
of its table queries and writes `SyncPull/pull_failures-<seed>.ndjson`.

### Resync passes (was: a paged resync can restart forever)

A pull at cursor `(r, id)` with `0 < r < horizon` got `resync_required`, and the client restarted from 0.
With page size 1 its next cursor is the first live row's position, and if that row's revision is below the
horizon the following pull got `resync_required` again. The trace test showed long runs of resyncs (seed 6
logged 101).

The model now has `quiet` (a `Quiesce` action stops writers and purges) and the progress property
`ResyncCompletes == quiet ~> Synced` under `WF_vars(PullStep)`. With `PassHorizon = FALSE`
(`SyncPull_resync_current.cfg`) TLC reports the livelock: `WriteCross(3, 2)`, `WriteOne(1, FALSE)`,
`Purge(1)` to horizon 3, `Quiesce`, then `Begin`, `ReadTable`, `Finish` from cursor `<<1, 2>>` loop back to
the same state.

The fix is the pass: a page whose next cursor is below the horizon returns that horizon as
`horizonRevision` (`pass` in the model), and the client sends it back. The server accepts a cursor below the
horizon only while that value equals the current horizon; a purge that moves the horizon still forces a
restart. `SyncPull.cfg` passes the safety invariants and `ResyncCompletes`. `Finish` logs `pass` (-1 for
none), and `tests/pull_window.rs` has `resync_over_several_pages_below_the_horizon_completes`, which fails
its bound of 50 pulls without the field and matches the reference with it.

### A purge inside a paged revision

A tuple cursor can stop inside a revision. Until 0.46 the guard compared only the revisions, so a cursor at
`(h, id)` counted as up to date at horizon `h`. The model could not show the fault, because `WriteSameRev`
wrote live rows only, and its inductive invariant recorded that a tombstone never shared its revision.

`WriteSameRev` now also writes two tombstones. With the old guard, `cursor[1] < horizon`, TLC violates
`NoResurrection`: the client holds row 2 live, a push writes tombstones for rows 1 and 2 at one revision,
a page of one row ends after the first tombstone, and the purge removes both and raises the horizon to that
revision. The guard accepts the cursor, and the second row stays in the replica. `BelowHorizon` compares the
whole key with `(horizon, MaxId)`, and `Finish` keeps `pass` by the same rule, so a rebuild whose page ends inside the
horizon's revision goes on and `ResyncCompletes` holds. `tests/pull_window.rs` has
`purge_inside_a_paged_revision_requires_a_resync` for the same run.
