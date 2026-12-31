# M-20 AuditArchive

Old audit and activity entries move from PostgreSQL into an object store. A job reads a batch, writes it
as one segment of a few objects, reads the objects back, and deletes the rows. A cleanup removes segments
whose entries expired and the objects of runs that crashed. The job can crash at any point, a second one
can take over while the first still runs, and a put whose answer got lost can land later.

The code is `rust/crates/baukit-audit/src/archive_job`. This page lists the rules that it must keep for the model
to apply. The job deletes audit rows, so each rule names the design that fails without it.

One database uses the store here. [ArchiveOwner](../ArchiveOwner/README.md) adds a copy of the database on the same store, and
[ArchiveHoldBack](../ArchiveHoldBack/README.md) has the order of many chains when the store fails.

## What maps to what

| Model | Implementation |
|---|---|
| `Stream` | `chain`: one hash chain of `baukit-audit`. `consents`: a chain where entry 2 ends the consent of entry 1. `activity`: the feeds, with one key per feed |
| `hot`, `anchor` | the rows in PostgreSQL, and the first sequence number of the chain that is not archived |
| `status` | the row of a segment: `writing`, `stored`, `abandoned`, `expiring`, then `emptied` and `gone` while the cleanup removes it |
| `rows`, `enc` | the entries that the run read, and the feed key that sealed each block |
| `objects` | the object store. A name holds one object, and a put to a taken name changes nothing |
| `flying`, `Put`, `Land`, `Settle` | a put that was sent, its arrival, and the moment after which it can no longer arrive |
| `Begin`, `StoreKeys`, `Commit` | three transactions of a run. `ReadBatch` is a read between the first two |
| `ReadBack` | `ArchiveStore::read_verified` for each object of the segment |
| `Crash` | process death, or a run that ends with an error or passes its deadline. The put it sent stays in `flying` |
| `Expire`, `PurgeHot`, `Erase` | the end of a retention period, the purge that exists today, and the deletion of an account |
| `EndSegment`, `MarkPayload`, `DeletePayload`, `DeleteObjects`, `DeleteRow`, `GiveUp` | the cleanup |
| `marked`, `MarkPayload` | the column `removing` of an object, and the transaction that sets it before the delete |
| `recorded` | `ended_at` of an archived consent. A trigger on the entries sets it when the ending commits, and the last transaction of a run when the consent leaves after its ending |
| `redacted`, `Redact` | an entry whose payload the purge cleared in PostgreSQL |
| `ReadFirst`, `ReadSecond` | a reader of both places: the chain verifier, or the answer to a user's request |

## The lost answer

A put whose answer got lost can land after the job that sent it has crashed, and after a delete of the same
name. `Land` has no condition on the worker, so every config contains this case. The model answers two
questions about it.

**Can the job delete rows although the object under their name is not the verified one?** Not when each run
has its own object names, reads every object back and compares the digest. It can in three designs:
`no_read_back` trusts the answer of the put. `taken_is_stored` reads "this name is taken" as "my object is
there", and the name holds the batch of an earlier run. `shared_name` compares the digest but derives the
name from the first entry, so the cleanup of a crashed run deletes the verified object of the next one.

**Can an object stay forever because nobody knows its name?** Yes, in four designs. `row_after_put` records
the segment in the last transaction, and a run that crashes before it leaves objects without a row.
`no_grace` deletes the objects and the row while a put can still land. `row_first` deletes the row before
the objects. `give_up_with_work` gives up the row of a crashed run only when there is a new batch, so the
last run before a quiet period keeps its objects. Rules 1, 7 and 8 close them.

## Rules for the code

1. **Row before put.** Insert the segment row as `writing` and commit before the first put. The row holds
   the segment id, and every object name follows from that id. The same transaction gives up an older
   `writing` row of the stream. A partial unique index allows one `writing` row per stream. Read the batch
   after this commit.
2. **New names per run.** Take a new segment id for every run and never derive a name from the entries.
   Build the bytes once. A retry sends the same bytes.
3. **Read back.** Call `read_verified` for every object and every copy before the commit. `AlreadyExists` and
   `Unavailable` say nothing about the content, so both lead to `read_verified`, and `NotFound` leads to
   another put.
4. **One deciding transaction.** Lock the segment row and stop unless it is still `writing`. Set it to
   `stored`, and delete the rows by the ids that the run read, never by a time range. A feed entry with an
   older time can commit after the read. For a chain, lock the head, require the anchor that the run read,
   and move the anchor before the delete, because the trigger on the entries allows a delete only below
   the anchor.
5. **Feed keys.** Store a new key before the put, and only where the feed has none. Seal with the key that
   the statement returns. Never overwrite a key, and never create the feed or its key again for an erased
   account. Leave the blocks of such an account out of the commit instead of failing it.
6. **Purge.** Once a chain is archived, the purge must not delete chain rows that no segment holds. It would
   move the anchor past them and leave a hole.
7. **Grace.** Before a delete, wait until no put to that name can arrive. That is the deadline of a run plus
   the longest time one put can take. The job checks its deadline before
   each put. The same wait applies to the payload of a stored segment. Then delete the objects, then the
   row.
8. **Give up without work.** The cleanup also gives up a `writing` row whose run is past its deadline when
   no entry waits for the archive.
9. **Expiry.** Delete the payload of a class when its last entry has expired. Decide that when it happens and
   not in the run that writes the segment, because a later entry can end a consent. The segments of a chain
   leave from the front only.
10. **Mark before delete.** Commit a mark on the row of a payload object before the store gets the delete. A store can
    refuse the delete, and the process can die between the object and its row. The verifier reads no marked object, so
    a missing one is a broken chain only without a mark.
11. **End of a consent.** Record the end of an archived consent in the transaction that commits its ending, in the
    database and not in the application, because an older version of the application still writes. Do not wait
    until the archive takes the ending. The purge can clear its payload before that, and then nobody knows whom it
    names.
12. **Readers.** Read the rows first and the segments second, or both in one snapshot, and drop duplicates by
    id. The other order misses the entries that move between the two reads.

The chain hash covers the tenant, chain, sequence number, time, data class, event type, event version, subject
and payload digest. The headers object has to hold all of them, or the verifier cannot compute the hash
after the payload expired.

## Trace validation

`AuditArchiveTrace.tla` checks the trace of one stream. `node` is the stream, `chain` or `activity`. The test
`archive_job/cleanup/trace_tests.rs` drives the steps of two runs and the cleanup in random order against PostgreSQL.
The step that deletes the objects and the step that deletes the rows of emptied segments run apart, as after a cleanup that
stopped between them. Lists such as `rows` and `hot` are numbers in order, with a space between them.

| Event | When the test logs it | `args` |
|---|---|---|
| `Write`, `Expire`, `Erase` | an entry committed, its period ended, an account was erased | `entry` or `user` |
| `Begin` | the row of the run committed | `worker`, `segment` |
| `ReadBatch`, `ReadNothing` | the run read its entries, or found none | `worker`, `rows` |
| `StoreKeys` | the feed keys committed, activity only | `worker` |
| `ReadBack` | every object was written and read back | `worker` |
| `Commit` | the last transaction ended. `stored` is false when the row was no longer its own | `worker`, `stored` |
| `Crash` | the run stopped, or ended with an error | `worker` |
| `GiveUp`, `MarkPayload`, `DeletePayload`, `EndSegment`, `DeleteObjects`, `DeleteRow` | a step of the cleanup, one line for each segment | `segment`, `class`, `last` |

A line carries the state after the step, read from PostgreSQL and the store: `hot`, `stored`, `objects`, and `anchor` or
`keyed`. A step of the cleanup changes many segments at once, so only its line with `last` has a state.
`DeleteObjects` means that the row became `emptied`, and `DeleteRow` that it is gone.

`Put`, `Land` and `Settle` are silent, and `StoreKeys` in a chain. `Silent` steps can explain at any time that a put can no
longer arrive, so the trace check does not prove that the cleanup waits for the grace period. `cleanup_tests.rs` does.
`PurgeHot`, `Redact`, `ReadFirst` and `ReadSecond` are not observed.

Golden traces in `traces/`:

- `chain_takeover_and_late_put`: the second run takes over, and an object of the first one arrives after its crash.
- `activity_erased_during_a_run`: an account is erased between its key and the commit.
- `chain_begins_between_objects_and_rows`: a run begins while emptied segments still have their rows.
- The `_rejected_at_` traces lose objects without a step of the cleanup, commit without a read back, delete an entry that
  the segment does not hold, delete a payload before it expired or without a mark, and bring the key of an erased account
  back.
- `misspelled_state_key_invalid_at_2`: the schema refuses it.

## Properties

- `NoEntryLost`: a written entry is in PostgreSQL or readable in a stored segment, unless it expired or its
  account was erased.
- `EachEntryOnce`: no entry is in a stored segment and in PostgreSQL, or in two stored segments.
- `ChainUnbroken`: the stored segments end where the rows begin, and have no hole.
- `ErasedIsUnreadable`: an erased account has no key and no row.
- `EveryObjectHasRow`: a row, or the run that is still at work, knows each object in the store.
- `MissingIsMarked`: an object of a stored segment is in the store or has a mark.
- `EndIsRecorded`: the archive knows the end of an archived consent once the ending committed. A consent whose payload
  was cleared before it left PostgreSQL needs none.
- `ReaderMissesNothing`: a reader sees every entry that was written before it began and is still kept.
- `EveryEntryLeavesPostgres`, `GivenUpIsRemoved` and `ExpiredIsRemoved`: under fairness each entry leaves
  PostgreSQL, a given up run leaves neither objects nor a row, and after the last expiry the store is empty.

## Configs

| Config | Result |
|---|---|
| `AuditArchive.cfg`, `_activity_fixed` | the rules above, two entries, two workers, one fault |
| `_consents_fixed` | the first config with a consent and its ending |
| `_reader_fixed`, `_activity_reader_fixed` | the same with a reader and one worker, for the activity stream without a fault |
| `_liveness_fixed`, `_activity_liveness_fixed` | the three properties under fairness, one worker, one fault. The activity config has one entry |
| `_delete_first_current` | rows deleted before the put: `NoEntryLost` fails |
| `_no_read_back_current` | commit after the put without a read: `NoEntryLost` fails |
| `_taken_is_stored_current` | a taken name counts as stored: `NoEntryLost` fails |
| `_shared_name_current` | names derived from the first entry: `NoEntryLost` fails |
| `_no_row_check_current` | commit without a look at the segment row: `NoEntryLost` fails |
| `_delete_by_range_current` | delete up to the last id: `NoEntryLost` fails |
| `_key_overwrite_current` | the last run's feed key wins: `NoEntryLost` fails |
| `_key_recreate_current` | a run stores a key for an erased account: `ErasedIsUnreadable` fails |
| `_first_expired_current` | payload deleted at the first expiry: `NoEntryLost` fails |
| `_any_order_current` | chain segments expire in any order: `ChainUnbroken` fails |
| `_hot_retention_current` | the purge deletes unarchived chain rows: `ChainUnbroken` fails |
| `_row_after_put_current` | the row is written in the last transaction: `EveryObjectHasRow` fails |
| `_no_grace_current` | delete without the wait: `EveryObjectHasRow` fails |
| `_row_first_current` | the row goes before the objects: `EveryObjectHasRow` fails |
| `_give_up_with_work_current` | a crashed run is given up only by the next batch: `ExpiredIsRemoved` fails |
| `_delete_before_mark_current` | an expired payload goes before its mark: `MissingIsMarked` fails |
| `_writer_records_end_current` | only a new version of the application records an ending: `EndIsRecorded` fails |
| `_end_at_archive_current` | an ending counts when the archive takes it: `EndIsRecorded` fails |
| `_segments_first_current` | a reader starts with the segments: `ReaderMissesNothing` fails |
| `residual/AuditArchive_three_entries.cfg`, `residual/AuditArchive_activity_three_entries.cfg` | the first two configs with three entries, for a run by hand |
| `residual/AuditArchive_activity_liveness_two_entries.cfg` | the activity liveness config with two entries, 392,161 distinct states in 75 seconds |

## Limits

- `flying` ends at some point. A request that a proxy or a paused process sends after the grace period is outside the
  model. A lifecycle rule of the bucket can catch it, but such a rule selects by prefix and age. It
  cannot replace the cleanup for consents, whose end is not known in advance.
- An erased account's blocks stay in the store until their segment expires. They are unreadable because the
  key is gone. A database backup still holds the key until the backup expires, and a restore has to repeat
  the erasures. In a chain, the deletion of the pseudonym does this work.
- In a bucket with versions or object lock, a delete adds a marker and the bytes stay. The model assumes
  that a delete removes them.
- A payload outlives its period by up to the time span of its segment, so the job limits that span.
- A store that refuses every delete keeps the objects. The model lets a payload delete fail at any time, and assumes that the
  delete of a whole segment succeeds at some point.
- The model has one place for the objects. That a segment stays when one of its stores is not configured is checked by
  `cleanup_tests.rs`, not here.
- The model loses no object after a successful read back. A second copy is a decision for operations.
- The model also passes when the commit does not compare the anchor of rule 4, with two entries and two faults. The
  look at the segment row already stops a stale run. The comparison is a
  second guard for the order of the chain.
