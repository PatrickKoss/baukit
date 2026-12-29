---------------------------- MODULE PendingAction ----------------------------
\* M-23: an action of an agent that waits until the user approves it.
\* Guards: rust/crates/baukit-auth/src/client_grant/recheck.rs
\* Guards: rust/crates/baukit-auth/src/client_grant/recheck/postgres.rs
\* Guards: rust/crates/baukit-auth/src/pending_action/postgres.rs
\* Guards: rust/crates/baukit-auth/src/pending_action/postgres/send.rs
\* Guards: rust/crates/baukit-auth/src/pending_action/postgres/cleanup.rs
\* Mutant: models/PendingAction/PendingAction.tla: `ClaimGuard = "state" => state[a] = "pending"` -> `TRUE`
\* Mutant: models/PendingAction/PendingAction.tla: `IF ~Alive(d) \/ (reached` -> `IF (reached`
\* Synced: 4e4350fecafdd4844f7be2b25f90caf8eba2c2d5
(* An agent asks, the question is stored, and a device of the user approves it.
   The approval is one transaction that takes the subject lock of the account,
   the row of the action, the object and at last the row of the credential.
   Each of these locks is a step of its own here, so that a revoke, an edit,
   the clock, an erasure and a crash can come between any two of them. A write
   runs in that transaction. A send is a job that the transaction enqueues.
   See README.md for the mapping to baukit-auth. *)
EXTENDS Naturals, TLC

CONSTANTS
    Devices,
    MaxGrants,   \* grants are numbered in the order of the reconnects
    MaxActions,  \* actions are numbered in the order of the questions
    MaxVersion,  \* versions of the one object that the actions name
    Limit,       \* writes per day of one grant
    Kinds,       \* subset of {"write", "send"}
    CredCheck,   \* "last": after the write, holding the row; "first": before the claim, holding the row; "door": before the claim, without a lock
    ClaimGuard,  \* "state": only a pending action; "none"
    ClockRead,   \* "claim": once the claim has its locks; "arrival": before the request waits for them
    VersionRead, \* "write": with the object locked; "claim": before that
    SendFrom,    \* "job" or "transaction"
    SendClaim,   \* "committed": a job claims its send in a commit of its own, once per action; "none"
    JobCheck,    \* "approved": the grant must be alive; "counted": and the send counts as a write again; "none"
    RevokeScope, \* "grant" or "actions": the revoke also cancels the actions
    CancelOn,    \* "dead": a dead grant cancels the action; "refusal": a reached limit too; "blind": without the state condition
    Fences,      \* subset of {"approve", "ask", "direct"}: the first two take the subject lock, the last is the recheck of a write that nobody approved
    PayloadDrop, \* "decision": in the statement that decides; "answer": after the commit
    PurgeExpired

ASSUME /\ Kinds \subseteq {"write", "send"}
       /\ CredCheck \in {"last", "first", "door"}
       /\ ClaimGuard \in {"state", "none"}
       /\ ClockRead \in {"claim", "arrival"}
       /\ VersionRead \in {"write", "claim"}
       /\ SendFrom \in {"job", "transaction"}
       /\ SendClaim \in {"committed", "none"}
       /\ JobCheck \in {"approved", "counted", "none"}
       /\ RevokeScope \in {"grant", "actions"}
       /\ CancelOn \in {"dead", "refusal", "blind"}
       /\ Fences \subseteq {"approve", "ask", "direct"}
       /\ PayloadDrop \in {"decision", "answer"}
       /\ PurgeExpired \in BOOLEAN

\* The two devices do the same, so TLC looks at one order of them.
Symmetry == Permutations(Devices)

Grants == 1..MaxGrants
Actions == 1..MaxActions

VARIABLES
    cur,        \* the grant that is not replaced
    dead,       \* revoked grants
    askFirst,   \* the current grant must ask before it writes
    used,       \* writes that the current grant counted today
    revoker,    \* "holding": a revoke has the row of the grant and wants the actions
    state,      \* per action: "none", "pending", "done", "rejected", "cancelled" or "erased"
    agrant,     \* per action: the grant that asked
    akind,
    aver,       \* per action: the version of the object in the payload
    expired,    \* per action: expires_at has passed
    payload,    \* per action: the payload is stored
    job,        \* per action: "none", "queued", "claimed", "sent": the mail is out and the job not completed, or "ended"
    sendClaims, \* the actions whose send a job claimed
    ver,        \* the version of the object
    pc,         \* per device
    act,        \* per device: the action of its request, 0 for none
    fresh,      \* per device, "arrival" only: the action was not expired when the request read the clock
    direct,     \* the grant whose unapproved write passed the door, 0 for none
    erasure,    \* "no", "running": it has the subject lock and deleted the product's rows, "done"
    runs,       \* per action: how often it took effect
    wrong       \* what went wrong so far, for the invariants

grantRow == <<cur, dead, askFirst>>
actionRows == <<state, agrant, akind, aver, expired, payload>>
request == <<pc, act, fresh>>
jobRows == <<job, sendClaims>>
vars == <<grantRow, used, revoker, actionRows, jobRows, ver, request, direct, erasure, runs, wrong>>

Init ==
    /\ cur = 1
    /\ dead = {}
    /\ askFirst = TRUE
    /\ used = 0
    /\ revoker = "idle"
    /\ state = [a \in Actions |-> "none"]
    /\ agrant = [a \in Actions |-> 0]
    /\ akind = [a \in Actions |-> "none"]
    /\ aver = [a \in Actions |-> 0]
    /\ expired = [a \in Actions |-> FALSE]
    /\ payload = [a \in Actions |-> FALSE]
    /\ job = [a \in Actions |-> "none"]
    /\ sendClaims = {}
    /\ ver = 1
    /\ pc = [d \in Devices |-> "idle"]
    /\ act = [d \in Devices |-> 0]
    /\ fresh = [d \in Devices |-> FALSE]
    /\ direct = 0
    /\ erasure = "no"
    /\ runs = [a \in Actions |-> 0]
    /\ wrong = {}

Note(what, happened) == IF happened THEN {what} ELSE {}
Least(a, b) == IF a < b THEN a ELSE b

(* Locks. A device holds them from the step that takes them to its commit, rollback or crash. *)

InTransaction == {"checking", "claimed", "written", "checked"}
SubjectFree == /\ erasure # "running"
               /\ \A d \in Devices : pc[d] \notin InTransaction
ActionFree(a) == \A d \in Devices : ~(act[d] = a /\ pc[d] \in {"claimed", "written", "checked"})
ObjectFree == \A d \in Devices : pc[d] \notin {"written", "checked"}
GrantHeldBy(d) == pc[d] = "checked" \/ (CredCheck = "first" /\ pc[d] \in InTransaction)
GrantShared(g) == \E d \in Devices : GrantHeldBy(d) /\ agrant[act[d]] = g

\* The subject lock of begin_fenced_write, and the fence that the erasure leaves behind.
Passes(fence) == fence \in Fences => SubjectFree /\ erasure = "no"

(* The agent *)

SameQuestion(g, k) ==
    {a \in Actions : state[a] = "pending" /\ agrant[a] = g /\ akind[a] = k /\ aver[a] = ver}
Unused == {a \in Actions : state[a] = "none"}

\* The same work on the same object as it was before. A new question takes its place.
OlderQuestions(g, k) ==
    {a \in Actions : state[a] = "pending" /\ agrant[a] = g /\ akind[a] = k /\ aver[a] # ver}

\* A repeated question gets the action it already has, so only a new one is a step. It first closes an
\* expired one. The request may have passed the door before a revoke, so any grant can still ask.
Ask(g, k) ==
    LET same == SameQuestion(g, k)
        closed == same \cup OlderQuestions(g, k)
        new == CHOOSE a \in Unused : \A b \in Unused : a <= b
    IN
    /\ g <= cur
    /\ askFirst
    /\ Passes("ask")
    /\ \A a \in same : expired[a]
    /\ \A a \in closed : ActionFree(a)
    /\ Unused # {}
    /\ state' = [a \in Actions |-> IF a = new THEN "pending" ELSE IF a \in closed THEN "cancelled" ELSE state[a]]
    /\ payload' = [a \in Actions |-> IF a = new THEN TRUE ELSE IF a \in closed THEN FALSE ELSE payload[a]]
    /\ agrant' = [agrant EXCEPT ![new] = g]
    /\ akind' = [akind EXCEPT ![new] = k]
    /\ aver' = [aver EXCEPT ![new] = ver]
    /\ wrong' = wrong \cup Note("stored after erasure", erasure # "no")
    /\ UNCHANGED <<grantRow, used, revoker, expired, jobRows, ver, request, direct, erasure, runs>>

\* A write of a grant that need not ask. It passes the door here and commits later.
DirectCheck ==
    /\ direct = 0
    /\ cur \notin dead
    /\ ~askFirst
    /\ direct' = cur
    /\ UNCHANGED <<grantRow, used, revoker, actionRows, jobRows, ver, request, erasure, runs, wrong>>

\* It holds the row of the grant from its recheck to its commit, so one step is enough.
DirectCommit ==
    LET asks == direct = cur /\ askFirst
        passes == /\ direct \notin dead
                  /\ "direct" \in Fences => ~asks
                  /\ direct = cur => used < Limit
    IN
    /\ direct # 0
    /\ SubjectFree
    /\ revoker = "idle"
    /\ direct' = 0
    /\ used' = IF erasure = "no" /\ passes /\ direct = cur THEN used + 1 ELSE used
    /\ wrong' = wrong \cup Note("unapproved", erasure = "no" /\ passes /\ asks)
    /\ UNCHANGED <<grantRow, revoker, actionRows, jobRows, ver, request, erasure, runs>>

(* A device of the user *)

Alive(d) == agrant[act[d]] \notin dead

End(d) ==
    /\ pc' = [pc EXCEPT ![d] = "idle"]
    /\ act' = [act EXCEPT ![d] = 0]
    /\ fresh' = [fresh EXCEPT ![d] = FALSE]

GoTo(d, phase) ==
    /\ pc' = [pc EXCEPT ![d] = phase]
    /\ UNCHANGED <<act, fresh>>

\* A first tap or a retry after a lost answer, whatever became of the action.
Approve(d, a) ==
    /\ pc[d] = "idle"
    /\ state[a] \notin {"none", "erased"}
    /\ CredCheck = "door" => agrant[a] \notin dead
    /\ pc' = [pc EXCEPT ![d] = "arrived"]
    /\ act' = [act EXCEPT ![d] = a]
    /\ fresh' = [fresh EXCEPT ![d] = ClockRead = "arrival" /\ ~expired[a]]
    /\ UNCHANGED <<grantRow, used, revoker, actionRows, jobRows, ver, direct, erasure, runs, wrong>>

\* "first" only: SELECT ... FOR SHARE on the grant, before the claim.
CheckFirst(d) ==
    /\ CredCheck = "first"
    /\ pc[d] = "arrived"
    /\ Passes("approve")
    /\ revoker = "idle"
    /\ IF Alive(d) /\ erasure # "done"
       THEN GoTo(d, "checking")
       ELSE GoTo(d, "cancelling")
    /\ UNCHANGED <<grantRow, used, revoker, actionRows, jobRows, ver, direct, erasure, runs, wrong>>

Claimable(d, a) ==
    /\ state[a] \notin {"none", "erased"}
    /\ ClaimGuard = "state" => state[a] = "pending"
    /\ IF ClockRead = "arrival" THEN fresh[d] ELSE ~expired[a]
    /\ VersionRead = "claim" => aver[a] = ver

\* UPDATE ... WHERE state = 'pending' AND expires_at > now. Without a row the answer is 404 or 409.
Claim(d) ==
    LET a == act[d] IN
    /\ IF CredCheck = "first" THEN pc[d] = "checking" ELSE pc[d] = "arrived" /\ Passes("approve")
    /\ ActionFree(a)
    /\ IF Claimable(d, a) THEN GoTo(d, "claimed") ELSE End(d)
    /\ wrong' = wrong \cup Note("expired", Claimable(d, a) /\ expired[a])
    /\ UNCHANGED <<grantRow, used, revoker, actionRows, jobRows, ver, direct, erasure, runs>>

\* The product's write, not committed yet. An outdated object rolls back and answers 409. A dead grant
\* cancels the action then too. The check has no step of its own, because this transaction wrote nothing.
Write(d) ==
    LET a == act[d]
        runsIt == VersionRead = "claim" \/ aver[a] = ver
        checksIt == ~runsIt /\ CredCheck = "last"
        sendsNow == runsIt /\ akind[a] = "send" /\ SendFrom = "transaction"
    IN
    /\ pc[d] = "claimed"
    /\ ObjectFree
    /\ checksIt => revoker = "idle"
    /\ IF runsIt THEN GoTo(d, "written")
       ELSE IF checksIt /\ ~Alive(d) THEN GoTo(d, "cancelling")
       ELSE End(d)
    /\ runs' = IF sendsNow THEN [runs EXCEPT ![a] = @ + 1] ELSE runs
    /\ wrong' = wrong \cup Note("outdated", runsIt /\ aver[a] # ver)
    /\ UNCHANGED <<grantRow, used, revoker, actionRows, jobRows, ver, direct, erasure>>

UsedBy(g) == IF g = cur THEN used ELSE 0

\* recheck_credential: the row of the grant FOR SHARE, then one write on its counter.
Recheck(d) ==
    LET reached == UsedBy(agrant[act[d]]) >= Limit IN
    /\ CredCheck = "last"
    /\ pc[d] = "written"
    /\ revoker = "idle"
    /\ \A e \in Devices : pc[e] # "checked"
    /\ IF ~Alive(d) \/ (reached /\ CancelOn = "refusal") THEN GoTo(d, "cancelling")
       ELSE IF reached THEN End(d)
       ELSE GoTo(d, "checked")
    /\ UNCHANGED <<grantRow, used, revoker, actionRows, jobRows, ver, direct, erasure, runs, wrong>>

Commit(d) ==
    LET a == act[d]
        sends == akind[a] = "send"
    IN
    /\ pc[d] = IF CredCheck = "last" THEN "checked" ELSE "written"
    /\ state' = [state EXCEPT ![a] = "done"]
    /\ payload' = [payload EXCEPT ![a] = PayloadDrop = "answer"]
    /\ job' = IF sends /\ SendFrom = "job" THEN [job EXCEPT ![a] = "queued"] ELSE job
    /\ runs' = IF sends THEN runs ELSE [runs EXCEPT ![a] = @ + 1]
    /\ used' = IF agrant[a] = cur THEN Least(used + 1, Limit) ELSE used
    /\ GoTo(d, "committed")
    /\ wrong' = wrong \cup Note("revoked", agrant[a] \in dead)
                      \cup Note("erased", erasure # "no")
                      \cup Note("unapproved", state[a] = "rejected")
    /\ UNCHANGED <<grantRow, revoker, agrant, akind, aver, expired, sendClaims, ver, direct, erasure>>

Answer(d) ==
    /\ pc[d] = "committed"
    /\ End(d)
    /\ payload' = IF PayloadDrop = "answer" THEN [payload EXCEPT ![act[d]] = FALSE] ELSE payload
    /\ UNCHANGED <<grantRow, used, revoker, state, agrant, akind, aver, expired, jobRows, ver, direct, erasure, runs, wrong>>

\* The second statement after the rollback.
Cancel(d) ==
    LET a == act[d]
        decided == state[a] \in {"done", "rejected"}
        hits == state[a] = "pending" \/ (CancelOn = "blind" /\ decided)
    IN
    /\ pc[d] = "cancelling"
    /\ ActionFree(a)
    /\ End(d)
    /\ state' = IF hits THEN [state EXCEPT ![a] = "cancelled"] ELSE state
    /\ payload' = IF hits THEN [payload EXCEPT ![a] = FALSE] ELSE payload
    /\ wrong' = wrong \cup Note("overwritten", hits /\ decided)
    /\ UNCHANGED <<grantRow, used, revoker, agrant, akind, aver, expired, jobRows, ver, direct, erasure, runs>>

\* The server dies or the answer gets lost. An open transaction rolls back. A committed one stays.
\* trace: not observed (the traced process always answers)
Crash(d) ==
    /\ pc[d] # "idle"
    /\ End(d)
    /\ UNCHANGED <<grantRow, used, revoker, actionRows, jobRows, ver, direct, erasure, runs, wrong>>

Reject(a) ==
    /\ Passes("approve")
    /\ state[a] = "pending"
    /\ ActionFree(a)
    /\ state' = [state EXCEPT ![a] = "rejected"]
    /\ payload' = [payload EXCEPT ![a] = FALSE]
    /\ UNCHANGED <<grantRow, used, revoker, agrant, akind, aver, expired, jobRows, ver, request, direct, erasure, runs, wrong>>

(* The job of an approved send. It claims the send, checks the grant, sends and completes. Its worker
   can die between any two of these, and the queue then runs the job again. *)

\* A retry finds the claim of the lost worker and ends the job, because the mail may be out.
ClaimSend(a) ==
    LET claims == SendClaim = "none" \/ (state[a] = "done" /\ a \notin sendClaims) IN
    /\ job[a] = "queued"
    /\ ActionFree(a)
    /\ job' = [job EXCEPT ![a] = IF claims THEN "claimed" ELSE "ended"]
    /\ sendClaims' = IF claims THEN sendClaims \cup {a} ELSE sendClaims
    /\ UNCHANGED <<grantRow, used, revoker, actionRows, ver, request, direct, erasure, runs, wrong>>

\* Without a send the job tells the user "not sent" and ends.
RunJob(a, sent) ==
    LET alive == agrant[a] \notin dead /\ erasure # "done"
        reached == JobCheck = "counted" /\ UsedBy(agrant[a]) >= Limit
        passes == JobCheck = "none" \/ (alive /\ ~reached)
    IN
    /\ job[a] = "claimed"
    /\ revoker = "idle"
    /\ JobCheck = "counted" => \A d \in Devices : pc[d] # "checked"
    /\ sent => passes
    /\ job' = [job EXCEPT ![a] = IF sent THEN "sent" ELSE "ended"]
    /\ runs' = IF sent THEN [runs EXCEPT ![a] = @ + 1] ELSE runs
    /\ used' = IF JobCheck = "counted" /\ passes /\ agrant[a] = cur THEN used + 1 ELSE used
    /\ wrong' = wrong \cup Note("revoked", sent /\ agrant[a] \in dead)
                      \cup Note("erased", sent /\ erasure = "done")
                      \cup Note("lost to the limit", alive /\ reached)
                      \cup Note("called not sent", ~sent /\ runs[a] > 0)
    /\ UNCHANGED <<grantRow, revoker, actionRows, sendClaims, ver, request, direct, erasure>>

FinishJob(a) ==
    /\ job[a] = "sent"
    /\ job' = [job EXCEPT ![a] = "ended"]
    /\ UNCHANGED <<grantRow, used, revoker, actionRows, sendClaims, ver, request, direct, erasure, runs, wrong>>

JobCrash(a) ==
    /\ job[a] \in {"claimed", "sent"}
    /\ job' = [job EXCEPT ![a] = "queued"]
    /\ UNCHANGED <<grantRow, used, revoker, actionRows, sendClaims, ver, request, direct, erasure, runs, wrong>>

(* The rest of the account *)

ChangeAskFirst ==
    /\ cur \notin dead
    /\ erasure = "no"
    /\ revoker = "idle"
    /\ ~GrantShared(cur)
    /\ askFirst' = ~askFirst
    /\ UNCHANGED <<cur, dead, used, revoker, actionRows, jobRows, ver, request, direct, erasure, runs, wrong>>

Revoke ==
    /\ cur \notin dead
    /\ erasure = "no"
    /\ ~GrantShared(cur)
    /\ IF RevokeScope = "grant"
       THEN dead' = dead \cup {cur} /\ UNCHANGED revoker
       ELSE revoker = "idle" /\ revoker' = "holding" /\ UNCHANGED dead
    /\ UNCHANGED <<cur, askFirst, used, actionRows, jobRows, ver, request, direct, erasure, runs, wrong>>

\* "actions" only: the revoke has the row of the grant and now cancels its open actions.
\* trace: not observed (the code revokes the grant only)
RevokeActions ==
    LET open == {a \in Actions : agrant[a] = cur /\ state[a] = "pending"} IN
    /\ revoker = "holding"
    /\ \A a \in open : ActionFree(a)
    /\ revoker' = "idle"
    /\ dead' = dead \cup {cur}
    /\ state' = [a \in Actions |-> IF a \in open THEN "cancelled" ELSE state[a]]
    /\ payload' = [a \in Actions |-> IF a \in open THEN FALSE ELSE payload[a]]
    /\ UNCHANGED <<cur, askFirst, used, agrant, akind, aver, expired, jobRows, ver, request, direct, erasure, runs, wrong>>

Reconnect ==
    /\ cur \in dead
    /\ cur < MaxGrants
    /\ erasure = "no"
    /\ cur' = cur + 1
    /\ askFirst' = TRUE
    /\ used' = 0
    /\ UNCHANGED <<dead, revoker, actionRows, jobRows, ver, request, direct, erasure, runs, wrong>>

\* The user or another client changes the object. It waits for a device that wrote it.
Edit ==
    /\ ver < MaxVersion
    /\ erasure = "no"
    /\ ObjectFree
    /\ ver' = ver + 1
    /\ UNCHANGED <<grantRow, used, revoker, actionRows, jobRows, request, direct, erasure, runs, wrong>>

EraseBegin ==
    /\ erasure = "no"
    /\ SubjectFree
    /\ erasure' = "running"
    /\ UNCHANGED <<grantRow, used, revoker, actionRows, jobRows, ver, request, direct, runs, wrong>>

\* It deletes the rows of the actions and the grants, waits for whoever holds one, and commits.
EraseCommit ==
    /\ erasure = "running"
    /\ revoker = "idle"
    /\ \A a \in Actions : ActionFree(a)
    /\ \A d \in Devices : ~GrantHeldBy(d)
    /\ erasure' = "done"
    /\ state' = [a \in Actions |-> IF state[a] = "none" THEN "none" ELSE "erased"]
    /\ payload' = [a \in Actions |-> FALSE]
    /\ aver' = [a \in Actions |-> 0]
    /\ expired' = [a \in Actions |-> FALSE]
    /\ UNCHANGED <<grantRow, used, revoker, agrant, akind, jobRows, ver, request, direct, runs, wrong>>

(* The clock *)

Expire(a) ==
    /\ state[a] = "pending"
    /\ ~expired[a]
    /\ expired' = [expired EXCEPT ![a] = TRUE]
    /\ UNCHANGED <<grantRow, used, revoker, state, agrant, akind, aver, payload, jobRows, ver, request, direct, erasure, runs, wrong>>

NextDay ==
    /\ used > 0
    /\ \A d \in Devices : pc[d] # "checked"
    /\ used' = 0
    /\ UNCHANGED <<grantRow, revoker, actionRows, jobRows, ver, request, direct, erasure, runs, wrong>>

\* The daily purge closes what expired without an answer.
Purge(a) ==
    /\ PurgeExpired
    /\ state[a] = "pending"
    /\ expired[a]
    /\ ActionFree(a)
    /\ state' = [state EXCEPT ![a] = "cancelled"]
    /\ payload' = [payload EXCEPT ![a] = FALSE]
    /\ UNCHANGED <<grantRow, used, revoker, agrant, akind, aver, expired, jobRows, ver, request, direct, erasure, runs, wrong>>

\* trace: not observed (each of its actions has its own line)
Step(d) ==
    CheckFirst(d) \/ Claim(d) \/ Write(d) \/ Recheck(d) \/ Commit(d) \/ Answer(d) \/ Cancel(d)

Next ==
    \/ \E g \in Grants, k \in Kinds : Ask(g, k)
    \/ DirectCheck
    \/ DirectCommit
    \/ \E d \in Devices : Step(d) \/ Crash(d) \/ \E a \in Actions : Approve(d, a)
    \/ \E a \in Actions : Reject(a) \/ Expire(a) \/ Purge(a)
    \/ \E a \in Actions : ClaimSend(a) \/ FinishJob(a) \/ JobCrash(a) \/ \E sent \in BOOLEAN : RunJob(a, sent)
    \/ ChangeAskFirst
    \/ Revoke
    \/ RevokeActions
    \/ Reconnect
    \/ Edit
    \/ EraseBegin
    \/ EraseCommit
    \/ NextDay

Spec == Init /\ [][Next]_vars

\* The clock runs, the purge runs, and a transaction ends.
FairSpec ==
    /\ Spec
    /\ \A a \in Actions : WF_vars(Expire(a)) /\ WF_vars(Purge(a))
    /\ \A d \in Devices : WF_vars(Step(d))

(* Invariants *)

RunsAtMostOnce == \A a \in Actions : runs[a] <= 1

\* Neither a rejected action nor a write of a grant that has to ask.
NoRunWithoutApproval == "unapproved" \notin wrong

NoRunAfterRevoke == "revoked" \notin wrong

\* The claim decides. A transaction that has the claim may commit after the expiry.
NoRunAfterExpiry == "expired" \notin wrong

NoRunAfterErasure == "erased" \notin wrong
NoActionAfterErasure == "stored after erasure" \notin wrong

\* What the action was approved for is what it runs on.
OutdatedRunsNothing == "outdated" \notin wrong

Replaced(a) ==
    \E b \in Actions : b > a /\ agrant[b] = agrant[a] /\ akind[b] = akind[a] /\ aver[b] > aver[a]

\* Only a dead grant, the expiry or a newer question cancels, so a reached limit leaves the action pending.
CancelledForCause ==
    \A a \in Actions : state[a] = "cancelled" => agrant[a] \in dead \/ expired[a] \/ Replaced(a)

DecisionStays == "overwritten" \notin wrong

\* The limit counts an approved send once, at the approval.
ApprovedSendIsNotLimited == "lost to the limit" \notin wrong

\* The user reads "not sent" only for a mail that did not go out.
NotSentIsTrue == "called not sent" \notin wrong

DecidedHasNoPayload ==
    \A a \in Actions : state[a] \in {"done", "rejected", "cancelled"} => ~payload[a]

\* A device that has the action waits for the grant, and the revoke that has the grant waits for the action.
NoDeadlock ==
    ~(revoker = "holding" /\ \E d \in Devices :
        pc[d] = "written" /\ CredCheck = "last" /\ agrant[act[d]] = cur /\ state[act[d]] = "pending")

PayloadGoes == \A a \in Actions : payload[a] ~> ~payload[a]

(* Probes: residual/*.cfg shows that each of these states is reached *)

NeverRunsApprovedWrite == \A a \in Actions : ~(akind[a] = "write" /\ runs[a] = 1)
NeverSendsApprovedMail == \A a \in Actions : ~(akind[a] = "send" /\ runs[a] = 1)
NeverRevokedDuringApproval == \A d \in Devices : ~(pc[d] = "written" /\ ~Alive(d))
NeverCancelledByRevoke == \A a \in Actions : ~(state[a] = "cancelled" /\ ~expired[a])
NeverReplacesQuestion == \A a \in Actions : ~(state[a] = "cancelled" /\ ~expired[a] /\ agrant[a] \notin dead)
NeverLosesSendAfterClaim == \A a \in Actions : ~(job[a] = "ended" /\ a \in sendClaims /\ runs[a] = 0 /\ agrant[a] \notin dead)
NeverRetriesSentJob == \A a \in Actions : ~(job[a] = "queued" /\ runs[a] = 1)
NeverExpiresBeforeClaim == \A d \in Devices : ~(pc[d] = "arrived" /\ state[act[d]] = "pending" /\ expired[act[d]])
NeverRetriesAfterCommit == \A d \in Devices : ~(pc[d] = "arrived" /\ state[act[d]] = "done")
NeverRunsAfterReachedLimit == \A d \in Devices : ~(pc[d] = "written" /\ used = Limit /\ Alive(d) /\ agrant[act[d]] = cur)
NeverErasedBeforeClaim == \A d \in Devices : ~(pc[d] = "arrived" /\ erasure = "done")
NeverOutdatedAtWrite == \A d \in Devices : ~(pc[d] = "claimed" /\ aver[act[d]] # ver)
NeverRunsForSecondGrant == \A a \in Actions : ~(agrant[a] = 2 /\ runs[a] = 1)
==============================================================================
