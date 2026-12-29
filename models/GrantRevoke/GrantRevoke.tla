----------------------------- MODULE GrantRevoke -----------------------------
\* M-19: the grant of one OAuth client, its chosen objects, its requests, their writes and jobs, and a revoke.
\* Guards: rust/crates/baukit-auth/src/client_grant/check.rs
\* Guards: rust/crates/baukit-auth/src/client_grant/recheck.rs
\* Guards: rust/crates/baukit-auth/src/client_grant/recheck/postgres.rs
\* Mutant: models/GrantRevoke/GrantRevoke.tla: `Design = "fixed" -> Holds(grant[r]) /\` -> `Design = "fixed" -> Holds(cur) /\`
\* Mutant: models/GrantRevoke/GrantRevoke.tla: `status[g] = "active" /\ allow[g]` -> `status[g] = "active"`
\* Mutant: models/GrantRevoke/GrantRevoke.tla: `status[g] = "active" /\ allow[g]` -> `allow[g]`
\* Mutant: models/GrantRevoke/GrantRevoke.tla: `/\ cur' = cur + 1` -> `/\ cur' = cur`
\* Mutant: models/GrantRevoke/GrantRevoke.tla: `Design = "fixed" -> Holds(grant[r]) /\ Inside(r, grant[r])` -> `Design = "fixed" -> Holds(grant[r])`
\* Mutant: models/GrantRevoke/GrantRevoke.tla: `Inside(r, g) == touches[r] \subseteq chosen[g]` -> `Inside(r, g) == touches[r] \cap chosen[g] # {}`
\* Mutant: models/GrantRevoke/GrantRevoke.tla: `ELSE Holds(cur) /\ objects \subseteq chosen[cur]` -> `ELSE Holds(cur)`
\* Synced: 73403f91110eebc0120a028cb8fbf73bd20bd72e
(* A request reads the grant at the door and writes later. The write reads the
   row of that grant again in its transaction and holds it with FOR SHARE until
   the commit, so the row lock orders it with every change of the row. That is
   why Commit is one step. A write can queue a job, which reads the row again
   in the same way. The user can limit a grant to chosen objects. A write names
   every object it touches, a move both of them, and the same read of the row
   compares them with the selection. See README.md for the mapping to baukit-auth. *)
EXTENDS Naturals

CONSTANTS
    Requests,
    Objects,    \* what a selection can name
    MaxGrants,  \* grants are numbered in the order of the reconnects
    Design      \* "fixed", "door", "naive", "cached" or "unselected"

ASSUME Design \in {"fixed", "door", "naive", "cached", "unselected"}

Grants == 1..MaxGrants

VARIABLES
    cur,        \* the grant that is not replaced
    status,     \* per grant
    allow,      \* per grant: it has the permission that the write needs
    chosen,     \* per grant: the objects it may touch, all of them without a selection
    ended,      \* the grants that a revoke or the expiry ever ended
    cache,      \* "cached" only: the grant a replica remembers as good, 0 for none
    phase,      \* per request
    grant,      \* per request: the grant that the door read
    touches,    \* per request: the objects that it reads or writes
    lateRead, lateWrite, lateJob,
    outsideRead, outsideWrite

vars == <<cur, status, allow, chosen, ended, cache, phase, grant, touches,
          lateRead, lateWrite, lateJob, outsideRead, outsideWrite>>

row == <<cur, status, allow, chosen, ended>>
late == <<lateRead, lateWrite, lateJob, outsideRead, outsideWrite>>
Touched == SUBSET Objects \ {{}}

Holds(g) == status[g] = "active" /\ allow[g]
Late(g) == g \in ended \/ ~allow[g]
Inside(r, g) == touches[r] \subseteq chosen[g]
Outside(r, g) == touches[r] \ chosen[g] # {}

Init ==
    /\ cur = 1
    /\ status = [g \in Grants |-> IF g = 1 THEN "active" ELSE "none"]
    /\ allow = [g \in Grants |-> FALSE]
    /\ chosen = [g \in Grants |-> Objects]
    /\ ended = {}
    /\ cache = 0
    /\ phase = [r \in Requests |-> "new"]
    /\ grant = [r \in Requests |-> 0]
    /\ touches = [r \in Requests |-> {}]
    /\ lateRead = FALSE
    /\ lateWrite = FALSE
    /\ lateJob = FALSE
    /\ outsideRead = FALSE
    /\ outsideWrite = FALSE

\* trace: not observed (the code has no cache, only the refused design does)
Fill ==
    /\ Design = "cached"
    /\ Holds(cur)
    /\ cache' = cur
    /\ UNCHANGED <<row, phase, grant, touches, late>>

\* The door. It also stands for a request that only reads.
Check(r, objects) ==
    LET passed == IF Design = "cached" THEN cache # 0
                  ELSE Holds(cur) /\ objects \subseteq chosen[cur]
        used == IF Design = "cached" THEN cache ELSE cur
    IN
    /\ phase[r] = "new"
    /\ phase' = [phase EXCEPT ![r] = IF passed THEN "admitted" ELSE "refused"]
    /\ grant' = [grant EXCEPT ![r] = used]
    /\ touches' = [touches EXCEPT ![r] = objects]
    /\ lateRead' = (lateRead \/ (passed /\ Late(used)))
    /\ outsideRead' = (outsideRead \/ (passed /\ ~(objects \subseteq chosen[used])))
    /\ UNCHANGED <<row, cache, lateWrite, lateJob, outsideWrite>>

Recheck(r) ==
    CASE Design = "fixed" -> Holds(grant[r]) /\ Inside(r, grant[r])
      [] Design = "unselected" -> Holds(grant[r])
      [] Design = "naive" -> Holds(cur)
      [] OTHER -> TRUE

Commit(r) ==
    /\ phase[r] = "admitted"
    /\ phase' = [phase EXCEPT ![r] = IF Recheck(r) THEN "queued" ELSE "refused"]
    /\ lateWrite' = (lateWrite \/ (Recheck(r) /\ Late(grant[r])))
    /\ outsideWrite' = (outsideWrite \/ (Recheck(r) /\ Outside(r, grant[r])))
    /\ UNCHANGED <<row, cache, grant, touches, lateRead, lateJob, outsideRead>>

RunJob(r) ==
    /\ phase[r] = "queued"
    /\ phase' = [phase EXCEPT ![r] = IF Recheck(r) THEN "done" ELSE "cancelled"]
    /\ lateJob' = (lateJob \/ (Recheck(r) /\ Late(grant[r])))
    /\ outsideWrite' = (outsideWrite \/ (Recheck(r) /\ Outside(r, grant[r])))
    /\ UNCHANGED <<row, cache, grant, touches, lateRead, lateWrite, outsideRead>>

Change(allowed) ==
    /\ status[cur] = "active"
    /\ allow' = [allow EXCEPT ![cur] = allowed]
    /\ UNCHANGED <<cur, status, chosen, ended, cache, phase, grant, touches, late>>

Select(objects) ==
    /\ status[cur] = "active"
    /\ chosen' = [chosen EXCEPT ![cur] = objects]
    /\ UNCHANGED <<cur, status, allow, ended, cache, phase, grant, touches, late>>

\* An empty selection does not exist, because a user could read it as "all".
\* trace: not observed (no grant stores a selection yet)
Narrow(objects) ==
    /\ objects # {}
    /\ objects \subseteq chosen[cur]
    /\ objects # chosen[cur]
    /\ Select(objects)

\* trace: not observed (no grant stores a selection yet)
Widen(objects) ==
    /\ chosen[cur] \subseteq objects
    /\ objects # chosen[cur]
    /\ Select(objects)

Revoke ==
    /\ status[cur] \in {"active", "expired"}
    /\ status' = [status EXCEPT ![cur] = "revoked"]
    /\ ended' = ended \cup {cur}
    /\ UNCHANGED <<cur, allow, chosen, cache, phase, grant, touches, late>>

Expire ==
    /\ status[cur] = "active"
    /\ status' = [status EXCEPT ![cur] = "expired"]
    /\ ended' = ended \cup {cur}
    /\ UNCHANGED <<cur, allow, chosen, cache, phase, grant, touches, late>>

\* The new grant has the default permissions, which never include a write.
Reconnect ==
    /\ status[cur] \in {"revoked", "expired"}
    /\ cur < MaxGrants
    /\ cur' = cur + 1
    /\ status' = [status EXCEPT ![cur'] = "active"]
    /\ allow' = [allow EXCEPT ![cur'] = FALSE]
    /\ chosen' = [chosen EXCEPT ![cur'] = Objects]
    /\ UNCHANGED <<ended, cache, phase, grant, touches, late>>

Next ==
    \/ Fill
    \/ \E r \in Requests, objects \in Touched : Check(r, objects)
    \/ \E r \in Requests : Commit(r) \/ RunJob(r)
    \/ \E allowed \in BOOLEAN : Change(allowed)
    \/ \E objects \in Touched : Narrow(objects) \/ Widen(objects)
    \/ Revoke
    \/ Expire
    \/ Reconnect

Spec == Init /\ [][Next]_vars

NoReadAfterRevoke == ~lateRead
NoWriteAfterRevoke == ~lateWrite
NoJobAfterRevoke == ~lateJob
NoReadOutsideSelection == ~outsideRead
NoWriteOutsideSelection == ~outsideWrite
=============================================================================
