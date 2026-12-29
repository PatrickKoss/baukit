------------------------- MODULE SuiteDeliveryTrace -------------------------
(* Trace spec for SuiteDelivery. One line per step of a delivery and per move of
   the clock, in minutes. state is the link row after the line, and next is what
   the job does then. A line of a job stands between two stops of its attempt,
   so other jobs run between its read, its claim and its result. Silent is only
   the lost claim before ReadAgain. See README.md. *)
EXTENDS SuiteDelivery

VARIABLES l

Row == {"disabled", "failures", "due", "probes", "failed_at"}
OfJob == [args |-> {"job"}, state |-> Row \cup {"next"}]

TraceSchema ==
    [Tick |-> [args |-> {"minute"}, state |-> Row],
     Take |-> [args |-> {"job"}, state |-> Row],
     Read |-> OfJob,
     Claim |-> OfJob,
     ReadAgain |-> OfJob,
     Deliver |-> OfJob,
     Fail |-> OfJob,
     Defer |-> OfJob,
     Crash |-> OfJob]

INSTANCE BaukitTrace WITH traceVars <- vars, Schema <- TraceSchema

ASSUME TraceSchemaValid

TraceJobs == {TraceLog[i].args.job : i \in {k \in 1..Len(TraceLog) : TraceLog[k].event # "Tick"}}

RowMatches ==
    /\ Logged(logline.state, "disabled", link'.disabled)
    /\ Logged(logline.state, "failures", link'.failures)
    /\ Logged(logline.state, "due", link'.due)
    /\ Logged(logline.state, "probes", link'.probes)
    /\ Logged(logline.state, "failed_at", link'.failedAt)

NextMatches == Logged(logline.state, "next", pc'[logline.args.job])

IsTick == IsEvent("Tick") /\ Tick(logline.args.minute)

IsTake == IsEvent("Take") /\ Take(logline.args.job)

IsRead == IsEvent("Read") /\ Read(logline.args.job)

IsClaim == IsEvent("Claim") /\ Claim(logline.args.job)

SilentLoseClaim ==
    /\ l <= Len(TraceLog)
    /\ logline.event = "ReadAgain"
    /\ Silent(LoseClaim(logline.args.job))

IsReadAgain == IsEvent("ReadAgain") /\ ReadAgain(logline.args.job)

IsDeliver == IsEvent("Deliver") /\ Deliver(logline.args.job)

IsFail == IsEvent("Fail") /\ Fail(logline.args.job)

IsDefer == IsEvent("Defer") /\ Defer(logline.args.job)

IsCrash == IsEvent("Crash") /\ Crash(logline.args.job)

TraceNext ==
    \/ SilentLoseClaim
    \/ (IsTick \/ IsTake) /\ RowMatches
    \/ /\ \/ IsRead
          \/ IsClaim
          \/ IsReadAgain
          \/ IsDeliver
          \/ IsFail
          \/ IsDefer
          \/ IsCrash
       /\ RowMatches
       /\ NextMatches

TraceInit == Init /\ TraceCursorInit

TraceSpec == TraceInit /\ [][TraceNext]_<<vars, l>>
=============================================================================
