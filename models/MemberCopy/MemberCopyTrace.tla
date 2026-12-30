--------------------------- MODULE MemberCopyTrace ---------------------------
(* Trace spec for MemberCopy, design "request". Each line is one hub change, one
   event that the product stores, or one step of a read. "open" are the people of
   the stored requests, 0 for everybody, and "members" are the people with access,
   both as PostgreSQL holds them after the line. See README.md. *)
EXTENDS MemberCopy

VARIABLES l

TraceSchema ==
    [Join |-> [args |-> {"person"}, state |-> {}],
     Leave |-> [args |-> {"person"}, state |-> {}],
     Seat |-> [args |-> {"person"}, state |-> {}],
     Switch |-> [args |-> {}, state |-> {}],
     Lose |-> [args |-> {"person", "lane"}, state |-> {}],
     Request |-> [args |-> {"person", "lane"}, state |-> {"open"}],
     RequestEverybody |-> [args |-> {}, state |-> {"open"}],
     Start |-> [args |-> {"read", "person"}, state |-> {}],
     Page |-> [args |-> {"read", "last"}, state |-> {"named"}],
     Write |-> [args |-> {"read"}, state |-> {"open", "members"}],
     Abort |-> [args |-> {"read"}, state |-> {}],
     Erase |-> [args |-> {"person"}, state |-> {"open", "members"}]]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

LoggedSet(k, v) ==
    LET logged == logline.state[k]
    IN  Logged([x \in {k} |-> {logged[i] : i \in DOMAIN logged}], k, v)

LoggedOpen == LoggedSet("open", wanted')
LoggedMembers == LoggedSet("members", {p \in People : Access(p)'})

IsJoin == IsEvent("Join") /\ Join(logline.args.person)
IsLeave == IsEvent("Leave") /\ Leave(logline.args.person)
IsSeat == IsEvent("Seat") /\ Seat(logline.args.person)
IsSwitch == IsEvent("Switch") /\ Switch
IsLose == IsEvent("Lose") /\ Lose(logline.args.person, logline.args.lane)

IsRequest ==
    /\ IsEvent("Request")
    /\ Request(logline.args.person, logline.args.lane)
    /\ LoggedOpen

IsRequestEverybody == IsEvent("RequestEverybody") /\ RequestEverybody /\ LoggedOpen

IsStart ==
    /\ IsEvent("Start")
    /\ IF logline.args.person = Everybody
       THEN StartListing(logline.args.read)
       ELSE StartForPerson(logline.args.read, logline.args.person)

\* A page names one person, or nobody (0), and tells of everybody up to "last".
NamedOnPage(p) == Listed(p) = (p = logline.state.named)

IsPage ==
    /\ IsEvent("Page")
    /\ Page(logline.args.read)
    /\ NextPerson(logline.args.read) = logline.args.last
    /\ NamedOnPage(logline.args.last)

\* The same page answers for the people before "last".
SilentPage ==
    /\ l \in 1..Len(TraceLog)
    /\ logline.event = "Page"
    /\ LET s == logline.args.read
       IN  /\ reads[s].todo \ reads[s].asked # {}
           /\ NextPerson(s) < logline.args.last
           /\ NamedOnPage(NextPerson(s))
           /\ Silent(Page(s))

IsWrite ==
    /\ IsEvent("Write")
    /\ Write(logline.args.read)
    /\ LoggedOpen /\ LoggedMembers

IsAbort == IsEvent("Abort") /\ Abort(logline.args.read)

IsErase ==
    /\ IsEvent("Erase")
    /\ Erase(logline.args.person)
    /\ LoggedOpen /\ LoggedMembers

TraceNext ==
    \/ IsJoin
    \/ IsLeave
    \/ IsSeat
    \/ IsSwitch
    \/ IsLose
    \/ IsRequest
    \/ IsRequestEverybody
    \/ IsStart
    \/ IsPage
    \/ SilentPage
    \/ IsWrite
    \/ IsAbort
    \/ IsErase

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
==============================================================================
