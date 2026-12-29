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
| `Propose`, `Put`, `CheckNext`, `CheckLast`, `Record`, `Mark`, `Forget`, `Claimed` | the steps of `claim_store`, in this order. Each is one transaction or one call of the store |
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

## Not covered

- `ArchiveOwner_no_wait_current` is a limit of the code too. A volume copy keeps its system identifier and timeline, so
  nothing makes it wait.
- `Forget` waits until no put to the name can arrive. The code does not. A put that arrives after its claim was deleted
  makes the name taken again, and a copy whose next claim has that number and value would pass.
- One segment stands for all of them, and one store for both. Each store has a row and claims of its own.
- Several workers of one database. `ownership_tests.rs` runs two of them.
- Traces. `ownership_tests.rs` stops a claim after each step and lets the copy run before and after the original.
