------------------------- MODULE AuditArchiveTrace -------------------------
(* Trace spec for AuditArchive. node is the stream, the same on every line. The
   arrival of a put and the end of its request have no emission point, so they
   are silent. See README.md for the event table. *)
EXTENDS AuditArchive, Sequences

VARIABLE l

StateKeys == {"hot", "stored", "objects"}
OnlyOne == {"anchor", "keyed"}

Full(args) == [args |-> args, state |-> StateKeys, optional |-> OnlyOne]
\* The code removes many rows at once, and only the last line has a state.
Bulk(args) ==
    [args |-> args \cup {"last"}, state |-> {}, optional |-> StateKeys \cup OnlyOne]

TraceSchema ==
    [Write |-> Full({"entry"}),
     Expire |-> Full({"entry"}),
     Erase |-> Full({"user"}),
     Begin |-> Full({"worker", "segment"}),
     ReadBatch |-> Full({"worker", "rows"}),
     ReadNothing |-> Full({"worker"}),
     StoreKeys |-> Full({"worker"}),
     ReadBack |-> Full({"worker"}),
     Commit |-> Full({"worker", "stored"}),
     Crash |-> Full({"worker"}),
     GiveUp |-> Bulk({"segment"}),
     MarkPayload |-> Bulk({"segment", "class"}),
     DeletePayload |-> Bulk({"segment", "class"}),
     EndSegment |-> Bulk({"segment"}),
     DeleteObjects |-> Bulk({"segment"}),
     DeleteRow |-> Bulk({"segment"})]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

TraceStream == TraceLog[1].node

ASSUME \A i \in 1..Len(TraceLog) : TraceLog[i].node = TraceStream

RECURSIVE Text(_)
Text(numbers) ==
    IF numbers = {} THEN ""
    ELSE LET first == Min(numbers)
             rest == numbers \ {first}
         IN ToString(first) \o (IF rest = {} THEN "" ELSE " " \o Text(rest))

Keyed ==
    LET with(u) == u \in Users /\ key'[u] # NoKey IN
    (IF with("u1") THEN "u1" ELSE "")
        \o (IF with("u1") /\ with("u2") THEN " " ELSE "")
        \o (IF with("u2") THEN "u2" ELSE "")

Count(held) ==
    Cardinality({place \in Segments \X Parts : held[place[1]][place[2]] # NoObject})

StateMatches(e) ==
    /\ HasKeys(e.state, StateKeys \cup (IF Chain THEN {"anchor"} ELSE {"keyed"}))
    /\ Logged(e.state, "hot", Text(hot'))
    /\ Logged(e.state, "anchor", anchor')
    /\ Logged(e.state, "keyed", Keyed)
    /\ Logged(e.state, "stored", Text({s \in Segments : status'[s] = "stored"}))
    /\ Logged(e.state, "objects", Count(objects'))

BulkMatches(e) == e.args.last => StateMatches(e)

IsWrite ==
    /\ IsEvent("Write")
    /\ Write(logline.args.entry)
    /\ StateMatches(logline)

IsExpire ==
    /\ IsEvent("Expire")
    /\ Expire(logline.args.entry)
    /\ StateMatches(logline)

IsErase ==
    /\ IsEvent("Erase")
    /\ Erase(logline.args.user)
    /\ StateMatches(logline)

IsBegin ==
    /\ IsEvent("Begin")
    /\ Begin(logline.args.worker)
    /\ job'[logline.args.worker] = logline.args.segment
    /\ StateMatches(logline)

IsReadBatch ==
    /\ IsEvent("ReadBatch")
    /\ ReadBatch(logline.args.worker)
    /\ Logged(logline.args, "rows", Text(rows'[job[logline.args.worker]]))
    /\ StateMatches(logline)

IsReadNothing ==
    /\ IsEvent("ReadNothing")
    /\ ReadNothing(logline.args.worker)
    /\ StateMatches(logline)

IsStoreKeys ==
    /\ IsEvent("StoreKeys")
    /\ ~Chain
    /\ StoreKeys(logline.args.worker)
    /\ StateMatches(logline)

\* The run goes on only when it read back every object.
IsReadBack ==
    /\ IsEvent("ReadBack")
    /\ ReadBack(logline.args.worker)
    /\ pc'[logline.args.worker] = "commit"
    /\ StateMatches(logline)

IsCommit ==
    /\ IsEvent("Commit")
    /\ Commit(logline.args.worker)
    /\ Logged(logline.args, "stored", status'[job[logline.args.worker]] = "stored")
    /\ StateMatches(logline)

IsCrash ==
    /\ IsEvent("Crash")
    /\ Crash(logline.args.worker)
    /\ StateMatches(logline)

IsGiveUp ==
    /\ IsEvent("GiveUp")
    /\ GiveUp(logline.args.segment)
    /\ BulkMatches(logline)

IsMarkPayload ==
    /\ IsEvent("MarkPayload")
    /\ MarkPayload(logline.args.segment, logline.args.class)
    /\ BulkMatches(logline)

IsDeletePayload ==
    /\ IsEvent("DeletePayload")
    /\ DeletePayload(logline.args.segment, logline.args.class)
    /\ BulkMatches(logline)

IsEndSegment ==
    /\ IsEvent("EndSegment")
    /\ EndSegment(logline.args.segment)
    /\ BulkMatches(logline)

IsDeleteObjects ==
    /\ IsEvent("DeleteObjects")
    /\ DeleteObjects(logline.args.segment)
    /\ BulkMatches(logline)

IsDeleteRow ==
    /\ IsEvent("DeleteRow")
    /\ DeleteRow(logline.args.segment)
    /\ BulkMatches(logline)

(* The silent steps are allowed only where the next line can need them. *)

More == l <= Len(TraceLog)
NextIs(events) == More /\ logline.event \in events
NextOf(w) == NextIs({"ReadBack", "Crash"}) /\ logline.args.worker = w

SilentStoreKeys(w) == Chain /\ NextOf(w) /\ StoreKeys(w)
SilentPut(w) == NextOf(w) /\ Put(w)
SilentLand(s, part) ==
    /\ More
    /\ Land(s, part)
    /\ "objects" \in DOMAIN logline.state => Count(objects') <= logline.state.objects
SilentSettle(s) == NextIs({"MarkPayload", "DeleteObjects"}) /\ Settle(s)

TraceNext ==
    \/ \E w \in Workers : Silent(SilentStoreKeys(w))
    \/ \E w \in Workers : Silent(SilentPut(w))
    \/ \E s \in Segments, part \in Parts : Silent(SilentLand(s, part))
    \/ \E s \in Segments : Silent(SilentSettle(s))
    \/ IsWrite
    \/ IsExpire
    \/ IsErase
    \/ IsBegin
    \/ IsReadBatch
    \/ IsReadNothing
    \/ IsStoreKeys
    \/ IsReadBack
    \/ IsCommit
    \/ IsCrash
    \/ IsGiveUp
    \/ IsMarkPayload
    \/ IsDeletePayload
    \/ IsEndSegment
    \/ IsDeleteObjects
    \/ IsDeleteRow

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
=============================================================================
