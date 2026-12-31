---------------------------- MODULE AuditArchive ----------------------------
\* M-20: old audit and activity entries move from PostgreSQL into an object store, and expire there.
\* Guards: rust/crates/baukit-audit/src/postgres.rs
\* Guards: rust/crates/baukit-audit/src/activity/postgres.rs
\* Guards: rust/crates/baukit-audit/src/archive_job/activity_run.rs
\* Guards: rust/crates/baukit-audit/src/archive_job/chain_run.rs
\* Guards: rust/crates/baukit-audit/src/archive_job/cleanup.rs
\* Guards: rust/crates/baukit-audit/src/archive_job/postgres.rs
\* Guards: rust/crates/baukit-audit/src/archive_job/postgres_activity.rs
\* Guards: rust/crates/baukit-audit/src/archive_job/postgres_cleanup.rs
\* Guards: rust/crates/baukit-audit/src/archive_job/postgres_feed_keys.rs
\* Guards: rust/crates/baukit-audit/src/archive_job/stores.rs
\* Mutant: models/AuditArchive/AuditArchive.tla: `job[w] = s => pc[w] = "commit"` -> `job[w] = s => TRUE`
\* Mutant: models/AuditArchive/AuditArchive.tla: `IF Verified(job[w]) THEN` -> `IF TRUE THEN`
\* Mutant: models/AuditArchive/AuditArchive.tla: `/\ rows[s] \subseteq expired` -> `/\ rows[s] # {}`
\* Mutant: models/AuditArchive/AuditArchive.tla: `ELSE <<s, class>> \in marked` -> `ELSE MayEnd(s, class)`
\* Synced: 5d2f419138e17d34a5c938b19874b6805c401100
(* One stream of entries, workers that move them in segments, and a cleanup
   that removes what expired or was given up. The chain stream keeps the order
   and the anchor of the hash chain. The activity stream has a key per user,
   and a user can be erased at any time. See README.md for the rules that an
   implementation must keep. *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    MaxEntries,
    Workers,
    MaxFaults,  \* crashes, and takeovers of a worker that still runs
    Stream,     \* "chain", "consents" (a chain whose entry 2 ends the consent of entry 1) or "activity"
    Reader,     \* "off", "hot_first" or "segments_first"
    Design      \* "fixed" or the name of one rejected design

ASSUME Stream \in {"chain", "consents", "activity"}
ASSUME Reader \in {"off", "hot_first", "segments_first"}
ASSUME Design \in {"fixed", "delete_first", "no_read_back", "no_row_check",
    "delete_by_range", "key_overwrite", "key_recreate", "no_grace",
    "row_first", "row_after_put", "shared_name", "taken_is_stored",
    "first_expired", "any_order", "hot_retention", "give_up_with_work",
    "delete_before_mark", "writer_records_end", "end_at_archive"}

Entries == 1..MaxEntries
\* Each run that ends without a fault moves an entry, so no run is missing.
Segments == 1..(MaxEntries + MaxFaults)
NoSegment == 0
NoObject == 0
Parts == {"headers", "short", "long"}
NoKey == 0
Chain == Stream # "activity"
Consent == 1
Ending == 2
Ends(e) == Stream = "consents" /\ e = Ending
Users == IF Chain THEN {} ELSE {"u1", "u2"}
Owner(e) == IF e % 2 = 1 THEN "u1" ELSE "u2"
Class(e) == IF Chain /\ e % 2 = 0 THEN "long" ELSE "short"
Min(S) == CHOOSE x \in S : \A y \in S : x <= y
Max(S) == CHOOSE x \in S : \A y \in S : x >= y

VARIABLES
    written,  \* the entries that were ever committed
    hot,      \* the entries with a row in PostgreSQL
    anchor,   \* chain: the first entry that is not archived
    expired,  \* the entries whose retention period has ended
    erased,   \* activity: the users whose feed row is gone
    key,      \* activity: user -> the run that made the stored key
    status,   \* segment -> state of its row
    rows,     \* segment -> the entries its run read
    enc,      \* segment -> user -> the key that sealed the block
    objects,  \* name -> part -> the run whose bytes the store holds
    flying,   \* segments with a put that can still land
    marked,   \* <<segment, class>>: the payload objects that may be missing
    redacted, \* the entries whose payload the purge cleared in PostgreSQL
    recorded, \* the archived consents whose end the archive knows
    pc, job,  \* worker -> its next step, and its segment
    faults,
    reading, seen, wanted  \* one reader of both places

vars == <<written, hot, anchor, expired, erased, key, status, rows, enc,
          objects, flying, marked, redacted, recorded, pc, job, faults,
          reading, seen, wanted>>
log == <<written, hot, anchor, expired>>
users == <<erased, key>>
segment == <<status, rows, enc>>
store == <<objects, flying>>
ends == <<redacted, recorded>>
workers == <<pc, job>>
reader == <<reading, seen, wanted>>

ClassesOf(s) == {Class(e) : e \in rows[s]}
PartsOf(s) == ClassesOf(s) \cup (IF Chain THEN {"headers"} ELSE {})
\* The other designs name an object after its first entry.
Name(s) == IF Design \in {"shared_name", "taken_is_stored"} /\ rows[s] # {}
           THEN Min(rows[s]) ELSE s
Holds(s, part) == objects[Name(s)][part] = s
Emptied(name) == [objects EXCEPT ![name] = [part \in Parts |-> NoObject]]
Stored == {s \in Segments : status[s] = "stored"}
Gone(e) == e \in expired \/ (~Chain /\ Owner(e) \in erased)

ReadableIn(s, e) ==
    /\ e \in rows[s]
    /\ Holds(s, Class(e))
    /\ Chain => Holds(s, "headers")
    /\ ~Chain => enc[s][Owner(e)] # NoKey /\ enc[s][Owner(e)] = key[Owner(e)]
InArchive(e) == \E s \in Stored : e \in rows[s]
Archived == {e \in Entries : \E s \in Stored : ReadableIn(s, e)}

Init ==
    /\ written = {}
    /\ hot = {}
    /\ anchor = 1
    /\ expired = {}
    /\ erased = {}
    /\ key = [u \in Users |-> NoKey]
    /\ status = [s \in Segments |-> "none"]
    /\ rows = [s \in Segments |-> {}]
    /\ enc = [s \in Segments |-> [u \in Users |-> NoKey]]
    /\ objects = [name \in Segments |-> [part \in Parts |-> NoObject]]
    /\ flying = {}
    /\ marked = {}
    /\ redacted = {}
    /\ recorded = {}
    /\ pc = [w \in Workers |-> "idle"]
    /\ job = [w \in Workers |-> NoSegment]
    /\ faults = 0
    /\ reading = "idle"
    /\ seen = {}
    /\ wanted = {}

(* The application and the clock. *)

\* The transaction that writes the ending records it, whichever version of the application runs it.
RecordedByWrite(e) ==
    LET known == recorded \cup {Consent} IN
    IF ~Ends(e) \/ ~InArchive(Consent) \/ Design = "end_at_archive" THEN {recorded}
    ELSE IF Design = "writer_records_end" THEN {recorded, known} ELSE {known}

\* The chain appends under the lock of its head row. Two feeds commit in any order.
Write(e) ==
    /\ e \notin written
    /\ Chain => \A earlier \in 1..(e - 1) : earlier \in written
    /\ ~Chain => Owner(e) \notin erased
    /\ written' = written \cup {e}
    /\ hot' = hot \cup {e}
    /\ recorded' \in RecordedByWrite(e)
    /\ UNCHANGED <<marked, redacted, anchor, expired, users, segment, store, workers, faults,
                   reader>>

\* A consent expires years after a later entry ended it, so no run knows the date.
Expire(e) ==
    /\ e \in written \ expired
    /\ expired' = expired \cup {e}
    /\ UNCHANGED <<marked, ends, written, hot, anchor, users, segment, store, workers, faults,
                   reader>>

Erase(u) ==
    /\ u \notin erased
    /\ erased' = erased \cup {u}
    /\ key' = [key EXCEPT ![u] = NoKey]
    /\ hot' = {e \in hot : Owner(e) # u}
    /\ UNCHANGED <<marked, ends, written, anchor, expired, segment, store, workers, faults, reader>>

\* The purge that exists today deletes expired rows that were never archived.
\* trace: not observed (the job refuses a retention period that ends before the archive takes the entry)
PurgeHot(e) ==
    /\ e \in hot \cap expired
    /\ ~Chain \/ (Design = "hot_retention" /\ e = anchor)
    /\ hot' = hot \ {e}
    /\ anchor' = IF Chain THEN anchor + 1 ELSE anchor
    /\ UNCHANGED <<marked, ends, written, expired, users, segment, store, workers, faults, reader>>

\* The purge clears expired payloads in PostgreSQL. The period of a consent starts with its end.
\* trace: not observed (the test has no consent)
Redact(e) ==
    /\ Ends(e)
    /\ e \in (hot \cap expired) \ redacted
    /\ redacted' = redacted \cup {e} \cup (hot \cap {Consent})
    /\ UNCHANGED <<marked, recorded, log, users, segment, store, workers, faults, reader>>

(* One run of the archive job. *)

Writing == {s \in Segments : status[s] = "writing"}
Abandoned(w) == \A s \in Writing : \A v \in Workers : job[v] # s
Fresh == {s \in Segments : status[s] = "none"}

\* One transaction gives up the row of the run before and inserts a new one.
Begin(w) ==
    /\ pc[w] = "idle"
    /\ hot # {}
    /\ Fresh # {}
    /\ Abandoned(w) \/ faults < MaxFaults
    /\ faults' = IF Abandoned(w) THEN faults ELSE faults + 1
    /\ LET s == Min(Fresh) IN
        /\ status' = [t \in Segments |->
            IF t = s THEN (IF Design = "row_after_put" THEN "unrecorded" ELSE "writing")
            ELSE IF status[t] = "writing" THEN "abandoned" ELSE status[t]]
        /\ job' = [job EXCEPT ![w] = s]
    /\ pc' = [pc EXCEPT ![w] = "read"]
    /\ UNCHANGED <<marked, ends, log, users, rows, enc, store, reader>>

Batches ==
    IF Chain THEN {anchor..last : last \in hot} ELSE SUBSET hot \ {{}}

ReadBatch(w) ==
    LET s == job[w] IN
    /\ pc[w] = "read"
    /\ \E batch \in Batches :
        /\ rows' = [rows EXCEPT ![s] = batch]
        /\ enc' = [enc EXCEPT ![s] = [u \in Users |->
            IF u \notin {Owner(e) : e \in batch} THEN NoKey
            ELSE IF key[u] = NoKey THEN s ELSE key[u]]]
        /\ hot' = IF Design = "delete_first" THEN hot \ batch ELSE hot
        /\ anchor' = IF Chain /\ Design = "delete_first" THEN Max(batch) + 1 ELSE anchor
    /\ pc' = [pc EXCEPT ![w] = "keys"]
    /\ UNCHANGED <<marked, ends, written, expired, users, status, store, job, faults, reader>>

\* An erasure or the purge took every entry since the run began.
ReadNothing(w) ==
    /\ pc[w] = "read"
    /\ hot = {}
    /\ status' = [status EXCEPT ![job[w]] = "abandoned"]
    /\ pc' = [pc EXCEPT ![w] = "idle"]
    /\ job' = [job EXCEPT ![w] = NoSegment]
    /\ UNCHANGED <<marked, ends, log, users, rows, enc, store, faults, reader>>

StoredKey(u, made) ==
    IF made = NoKey THEN key[u]
    ELSE IF u \in erased THEN (IF Design = "key_recreate" THEN made ELSE NoKey)
    ELSE IF key[u] = NoKey \/ Design = "key_overwrite" THEN made
    ELSE key[u]

\* The run seals each block with the key that the statement returns, not with the one it made.
StoreKeys(w) ==
    LET s == job[w] IN
    /\ pc[w] = "keys"
    /\ key' = [u \in Users |-> StoredKey(u, enc[s][u])]
    /\ enc' = [enc EXCEPT ![s] = [u \in Users |->
        IF enc[s][u] = NoKey THEN NoKey ELSE StoredKey(u, enc[s][u])]]
    /\ pc' = [pc EXCEPT ![w] = "put"]
    /\ UNCHANGED <<marked, ends, log, erased, status, rows, store, job, faults, reader>>

\* trace: not observed (the trace has the end of all puts, ReadBack)
Put(w) ==
    /\ pc[w] = "put"
    /\ flying' = flying \cup {job[w]}
    /\ pc' = [pc EXCEPT ![w] = IF Design = "no_read_back" THEN "commit" ELSE "verify"]
    /\ UNCHANGED <<marked, ends, log, users, segment, objects, job, faults, reader>>

\* The store takes a name once. Every retry sends the same bytes, also after the
\* run crashed or gave up.
\* trace: not observed (the store does not tell when an object arrives)
Land(s, part) ==
    /\ s \in flying
    /\ part \in PartsOf(s)
    /\ objects[Name(s)][part] = NoObject
    /\ objects' = [objects EXCEPT ![Name(s)][part] = s]
    /\ UNCHANGED <<marked, ends, log, users, segment, flying, workers, faults, reader>>

\* The request ended, or the store dropped what it had acknowledged.
\* trace: not observed (the end of a lost request has no event)
Settle(s) ==
    /\ s \in flying
    /\ flying' = flying \ {s}
    /\ UNCHANGED <<marked, ends, log, users, segment, objects, workers, faults, reader>>

Verified(s) ==
    \A part \in PartsOf(s) :
        IF Design = "taken_is_stored" THEN objects[Name(s)][part] # NoObject ELSE Holds(s, part)

ReadBack(w) ==
    /\ pc[w] = "verify"
    /\ pc' = [pc EXCEPT ![w] =
        IF Verified(job[w]) THEN "commit" ELSE "put"]
    /\ UNCHANGED <<marked, ends, log, users, segment, store, job, faults, reader>>

MayCommit(s) ==
    /\ status[s] \in {"writing", "unrecorded"} \/ Design = "no_row_check"
    /\ (Chain /\ Design # "delete_first") => anchor = Min(rows[s])

Deleted(s) ==
    IF Design = "delete_by_range" THEN 1..Max(rows[s]) ELSE rows[s]

\* The segment of a consent takes an ending that has a payload in PostgreSQL.
RecordedByCommit(s) ==
    IF Stream # "consents" \/ Ending \notin (hot \cup rows[s]) \ redacted THEN recorded
    ELSE IF Consent \in rows[s] \/ (Design = "end_at_archive" /\ Ending \in rows[s])
    THEN recorded \cup {Consent}
    ELSE recorded

\* One transaction: lock the segment row, record the segment, delete the entries.
Commit(w) ==
    LET s == job[w] IN
    /\ pc[w] = "commit"
    /\ IF MayCommit(s)
       THEN /\ status' = [status EXCEPT ![s] = "stored"]
            /\ hot' = hot \ Deleted(s)
            /\ anchor' = IF Chain THEN Max(rows[s]) + 1 ELSE anchor
            /\ recorded' = RecordedByCommit(s)
       ELSE UNCHANGED <<status, hot, anchor, recorded>>
    /\ pc' = [pc EXCEPT ![w] = "idle"]
    /\ job' = [job EXCEPT ![w] = NoSegment]
    /\ UNCHANGED <<marked, redacted, written, expired, users, rows, enc, store, faults, reader>>

Crash(w) ==
    /\ pc[w] # "idle"
    /\ faults < MaxFaults
    /\ faults' = faults + 1
    /\ pc' = [pc EXCEPT ![w] = "idle"]
    /\ job' = [job EXCEPT ![w] = NoSegment]
    /\ UNCHANGED <<marked, ends, log, users, segment, store, reader>>

(* The cleanup. *)

\* The run after a crash may find nothing to move, and still has to give up the row.
GiveUp(s) ==
    /\ Design # "give_up_with_work"
    /\ status[s] = "writing"
    /\ \A w \in Workers : job[w] # s
    /\ status' = [status EXCEPT ![s] = "abandoned"]
    /\ UNCHANGED <<marked, ends, log, users, rows, enc, store, workers, faults, reader>>

ClassEnded(s, class) ==
    LET ofClass == {e \in rows[s] : Class(e) = class} IN
    IF Design = "first_expired" THEN ofClass \cap expired # {} ELSE ofClass \subseteq expired

MayEnd(s, class) ==
    /\ status[s] = "stored"
    /\ class \in ClassesOf(s)
    /\ s \notin flying \/ Design = "no_grace"
    /\ ClassEnded(s, class)

\* The row of the object says that it may be missing, before the first delete.
MarkPayload(s, class) ==
    /\ MayEnd(s, class)
    /\ <<s, class>> \notin marked
    /\ marked' = marked \cup {<<s, class>>}
    /\ UNCHANGED <<ends, log, users, segment, store, workers, faults, reader>>

\* The store may refuse this step, or the cleanup may stop before it.
DeletePayload(s, class) ==
    /\ status[s] = "stored"
    /\ IF Design = "delete_before_mark" THEN MayEnd(s, class) ELSE <<s, class>> \in marked
    /\ Holds(s, class)
    /\ objects' = [objects EXCEPT ![Name(s)][class] = NoObject]
    /\ UNCHANGED <<marked, ends, log, users, segment, flying, workers, faults, reader>>

First(s) == \A t \in Stored : Min(rows[s]) <= Min(rows[t])

EndSegment(s) ==
    /\ status[s] = "stored"
    /\ rows[s] \subseteq expired
    /\ (Chain /\ Design # "any_order") => First(s)
    /\ status' = [status EXCEPT ![s] = IF Design = "row_first" THEN "gone" ELSE "expiring"]
    /\ UNCHANGED <<marked, ends, log, users, rows, enc, store, workers, faults, reader>>

\* The grace period of the row is longer than a run and its slowest put.
GraceOver(s) ==
    \/ Design = "no_grace"
    \/ /\ s \notin flying
       /\ \A w \in Workers : job[w] = s => pc[w] = "commit"

DeleteObjects(s) ==
    /\ status[s] \in {"abandoned", "expiring"}
    /\ GraceOver(s)
    /\ objects' = Emptied(Name(s))
    /\ status' = [status EXCEPT ![s] = "emptied"]
    /\ UNCHANGED <<marked, ends, log, users, rows, enc, flying, workers, faults, reader>>

DeleteRow(s) ==
    /\ status[s] = "emptied"
    /\ status' = [status EXCEPT ![s] = "gone"]
    /\ UNCHANGED <<marked, ends, log, users, rows, enc, store, workers, faults, reader>>

(* The verifier of the chain, or the answer to a user's request. *)

See(entries) == seen' = seen \cup entries

\* trace: not observed (a reader changes nothing)
ReadFirst ==
    /\ Reader # "off"
    /\ reading = "idle"
    /\ reading' = "half"
    /\ wanted' = written
    /\ See(IF Reader = "hot_first" THEN hot ELSE Archived)
    /\ UNCHANGED <<marked, ends, log, users, segment, store, workers, faults>>

\* trace: not observed (a reader changes nothing)
ReadSecond ==
    /\ reading = "half"
    /\ reading' = "done"
    /\ See(IF Reader = "hot_first" THEN Archived ELSE hot)
    /\ wanted' = {e \in wanted : ~Gone(e)}
    /\ UNCHANGED <<marked, ends, log, users, segment, store, workers, faults>>

Work(w) ==
    \/ ReadBatch(w)
    \/ ReadNothing(w)
    \/ StoreKeys(w)
    \/ Put(w)
    \/ ReadBack(w)
    \/ Commit(w)

Remove(s) == GiveUp(s) \/ EndSegment(s) \/ DeleteObjects(s) \/ DeleteRow(s)

Next ==
    \/ \E e \in Entries : Write(e) \/ Expire(e) \/ PurgeHot(e) \/ Redact(e)
    \/ \E u \in Users : Erase(u)
    \/ \E w \in Workers :
        \/ Begin(w)
        \/ ReadBatch(w)
        \/ ReadNothing(w)
        \/ StoreKeys(w)
        \/ Put(w)
        \/ ReadBack(w)
        \/ Commit(w)
        \/ Crash(w)
    \/ \E s \in Segments, part \in Parts : Land(s, part)
    \/ \E s \in Segments : Settle(s) \/ Remove(s)
    \/ \E s \in Segments, class \in {"short", "long"} :
        MarkPayload(s, class) \/ DeletePayload(s, class)
    \/ ReadFirst
    \/ ReadSecond

Spec == Init /\ [][Next]_vars

FairSpec ==
    /\ Spec
    /\ \A w \in Workers : WF_vars(Work(w))
    /\ WF_vars(\E w \in Workers : Abandoned(w) /\ Begin(w))
    /\ SF_vars(\E s \in Segments, part \in Parts : Land(s, part))
    /\ WF_vars(\E s \in Segments : Settle(s))
    /\ WF_vars(\E s \in Segments : Remove(s))

NoEntryLost == \A e \in written : e \in hot \/ e \in Archived \/ Gone(e)

EachEntryOnce ==
    /\ \A s \in Stored : rows[s] \cap hot = {}
    /\ \A s, t \in Stored : s # t => rows[s] \cap rows[t] = {}

\* The archive ends where the rows begin, and has no hole.
ChainUnbroken ==
    Chain =>
        /\ hot = {e \in written : e >= anchor}
        /\ LET held == UNION {rows[s] : s \in Stored} IN
            held # {} => held = Min(held)..(anchor - 1)

ErasedIsUnreadable ==
    \A u \in erased : key[u] = NoKey /\ \A e \in hot : Owner(e) # u

\* No object stays that no row and no running job knows, so the cleanup finds each one.
Known(s) ==
    \/ status[s] \notin {"none", "gone", "unrecorded"}
    \/ status[s] = "unrecorded" /\ \E w \in Workers : job[w] = s
EveryObjectHasRow ==
    \A name \in Segments, part \in Parts :
        objects[name][part] # NoObject => Known(objects[name][part])

\* The verifier calls a chain broken when an object without a mark is missing.
MissingIsMarked ==
    \A s \in Stored : \A part \in PartsOf(s) : Holds(s, part) \/ <<s, part>> \in marked

\* The payload of a consent whose end nobody recorded would stay forever.
EndIsRecorded ==
    (Stream = "consents" /\ Ending \in written /\ InArchive(Consent)) =>
        Consent \in recorded \cup redacted

ReaderMissesNothing == reading = "done" => wanted \subseteq seen

EveryEntryLeavesPostgres == \A e \in Entries : e \in written ~> e \notin hot
GivenUpIsRemoved ==
    \A s \in Segments : status[s] = "abandoned" ~> status[s] = "gone"
ExpiredIsRemoved ==
    (expired = Entries) ~>
        (\A s \in Segments :
            /\ \A part \in Parts : objects[s][part] = NoObject
            /\ status[s] \in {"none", "gone"})
=============================================================================
