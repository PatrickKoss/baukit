# M-24 ArchiveOwner

An object store with old audit entries belongs to one database. A second database that began as a copy of the first, such as a
restored one, has the same rows. Without a check it takes a segment that the original finished for one of a run that crashed,
and deletes the only copy of the entries. The model has both databases on one store, with one segment.

The code is `rust/crates/baukit-audit/src/archive_job/ownership.rs` and `postgres_ownership.rs`.

## What maps to what

| Model | Implementation |
|---|---|
| `row` | the row of the store in `baukit_audit_archive_owners`, and the status of the segment |
| `claims`, `marker` | the objects `owner/run-<number>` and `owner/claimed` |
| `object` | the objects of the segment |
| `Copy` | a restore, a volume snapshot or a dump, at any point |
| `wait`, `RunEnded` | the 36 hours that a database with a new system identifier or timeline waits. The model takes them as the time in which the original claims again |
| `StopForGood` | a person stops the original. Then the copy needs no wait |
| `Propose`, `Put`, `CheckNext`, `CheckLast`, `Record`, `Mark`, `Forget`, `Forgotten`, `Claimed` | the steps of `claim_store`, in this order. Each is one transaction or one call of the store |
| `fresh` | the value that this call made. One that was in the row already completes the claim of a crashed run and does not count |
| `flying`, `Land` | a put whose answer got lost and that arrives later |
| `Commit`, `Delete` | what a claim protects: the transaction that deletes rows, and a batch of deletes in the store |
| `Crash`, `Retry` | a run that stops anywhere, and the next daily run |

## What it checks

- `OnlyCopyStays`: a database that deleted its rows finds the object that holds them.
- `AloneGoesOn`: without a copy no crash and no lost answer stops the archive.
- `NotBothRefused`: one of the two databases can always go on.

| Config | Verdict |
|---|---|
| `ArchiveOwner` | the copy is taken at any point and waits. Passes |
| `ArchiveOwner_between_runs_fixed` | the copy does not wait and is taken between two runs of the original. Passes |
| `ArchiveOwner_no_claim_current` | without claims the copy deletes the only copy |
| `ArchiveOwner_no_marker_current` | a copy from before the first claim cannot tell that the original claimed |
| `ArchiveOwner_last_before_put_current` | looking for the last claim before the put of the next one lets both pass |
| `ArchiveOwner_old_value_counts_current` | a value that was in the row already is in the copy too, so both accept the same object |
| `ArchiveOwner_no_wait_current` | a copy that is taken between the claim of a run and its transaction, and that does not wait, deletes the segment |

## Trace validation

`ArchiveOwnerTrace.tla` checks the trace of both databases on one store. `node` is the database, `original` or `copy`,
or `test` for what happens to both. The test `archive_job/ownership/trace_tests.rs` copies a real PostgreSQL database,
between two runs or in the middle of one before a call of the store, stops runs at random calls of the store, and loses
answers of claims. Values are numbers in the order in which they came up.

| Event | When it is logged | Line |
|---|---|---|
| `Start` | `claim_store` begins | |
| `Propose` | the row has a next value | args `fresh`: false for a value of an earlier run, state `value` |
| `Put` | the store answered the put of the claim | args `answer`: `made`, `taken` or `lost` |
| `CheckNext` | the run read the claim back | state `found`: `own`, `other` or `nothing` |
| `CheckLast` | the run looked for its last claim, or for the marker before its first one | state `found`, also `first` or `marker` |
| `Record` | the claim is in the row | state `number` |
| `Mark` | the put of the marker ended | args `made` |
| `Forget` | an old claim is deleted | args `number` |
| `Forgotten` | the row says so | state `forgotten` |
| `Claimed` | the claim is complete | state `counts`: whether it protects an act |
| `BeginSegment`, `PutObject`, `Commit`, `GiveUp`, `Delete` | the steps of the segment | |
| `Copy`, `StopForGood`, `Land` | the test copied the database, stopped the original, let a late put arrive | state `claims`: the numbers in the store, `Copy` also args `waits` |
| `Crash` | the test dropped the run at a call of the store | state `claims` |

Silent steps are allowed only where the next line needs them:

- the call of the store that a run was in when it stopped, before `Crash`
- `Mark` after the first deleted claim, because the code puts the marker only before it
- `Nothing`, `Retry` and `RunEnded`, before the next step of that database

So a trace does not prove that the code waits for the end of a run, or that it puts the marker again.

Golden traces in `traces/`:

- `copy_during_a_run_is_refused`: the original goes on, and the copy finds its last claim gone.
- `copy_goes_on_after_the_original_stopped`: the copy claims and deletes.
- `late_put_of_a_crashed_claim_counts`: the next run finds the late object and completes the claim, which protects nothing.
- `crash_between_the_delete_and_its_note`: a claim is gone and the row does not say so.
- The `_rejected_at_` traces record before the put, skip the check of the last claim or of the marker, act on an old value or
  without a new claim, end a run after a claim with an old value, and let the copy start before its wait is over.
- `misspelled_state_key_invalid_at_2`: the schema refuses it.

## Not covered

- `ArchiveOwner_no_wait_current` is a limit of the code too. A volume copy keeps its system identifier and timeline, so
  nothing makes it wait.
- `Forget` waits until no put to the name can arrive. The code does not. A put that arrives after its claim was deleted
  makes the name taken again, and a copy whose next claim has that number and value would pass. The trace test makes no
  such put: it delays only a put to an empty name, and lets it arrive before the next run.
- One segment stands for all of them, and one store for both. Each store has a row and claims of its own.
- The object `owner/database`, which names the database of a store before its first claim. In the trace test the row with
  that name exists before the copy is made. A copy from before that gets a name of its own, and the store refuses one of
  the two.
- Several workers of one database. `ownership_tests.rs` runs two of them.
- A put that the store answers with "taken" while the name is empty afterwards. The code ends that run with a refusal.
