----------------------------- MODULE GrantRevoke -----------------------------
\* M-19: the grant of one OAuth client, its requests, their writes and jobs, and a revoke.
\* Guards: rust/crates/baukit-auth/src/client_grant/check.rs
\* Guards: rust/crates/baukit-auth/src/client_grant/recheck.rs
\* Guards: rust/crates/baukit-auth/src/client_grant/recheck/postgres.rs
\* Mutant: models/GrantRevoke/GrantRevoke.tla: `Design = "fixed" -> Holds(grant[r])` -> `Design = "fixed" -> Holds(cur)`
\* Mutant: models/GrantRevoke/GrantRevoke.tla: `status[g] = "active" /\ allow[g]` -> `status[g] = "active"`
\* Mutant: models/GrantRevoke/GrantRevoke.tla: `status[g] = "active" /\ allow[g]` -> `allow[g]`
\* Mutant: models/GrantRevoke/GrantRevoke.tla: `/\ cur' = cur + 1` -> `/\ cur' = cur`
\* Synced: c9b6efeb8ab553818fc44d0470ca45f65b2352d2
(* A request reads the grant at the door and writes later. The write reads the
   row of that grant again in its transaction and holds it with FOR SHARE until
   the commit, so the row lock orders it with every change of the row. That is
   why Commit is one step. A write can queue a job, which reads the row again
   in the same way. See README.md for the mapping to baukit-auth. *)
EXTENDS Naturals

CONSTANTS
    Requests,
    MaxGrants,  \* grants are numbered in the order of the reconnects
    Design      \* "fixed", "door", "naive" or "cached"

ASSUME Design \in {"fixed", "door", "naive", "cached"}

Grants == 1..MaxGrants

VARIABLES
    cur,        \* the grant that is not replaced
    status,     \* per grant
    allow,      \* per grant: it has the permission that the write needs
    ended,      \* the grants that a revoke or the expiry ever ended
    cache,      \* "cached" only: the grant a replica remembers as good, 0 for none
    phase,      \* per request
    grant,      \* per request: the grant that the door read
    lateRead, lateWrite, lateJob

vars == <<cur, status, allow, ended, cache, phase, grant, lateRead, lateWrite, lateJob>>

row == <<cur, status, allow, ended>>
late == <<lateRead, lateWrite, lateJob>>

Holds(g) == status[g] = "active" /\ allow[g]
Late(g) == g \in ended \/ ~allow[g]

Init ==
    /\ cur = 1
    /\ status = [g \in Grants |-> IF g = 1 THEN "active" ELSE "none"]
    /\ allow = [g \in Grants |-> FALSE]
    /\ ended = {}
    /\ cache = 0
    /\ phase = [r \in Requests |-> "new"]
    /\ grant = [r \in Requests |-> 0]
    /\ lateRead = FALSE
    /\ lateWrite = FALSE
    /\ lateJob = FALSE

\* trace: not observed (the code has no cache, only the refused design does)
Fill ==
    /\ Design = "cached"
    /\ Holds(cur)
    /\ cache' = cur
    /\ UNCHANGED <<row, phase, grant, late>>

\* The door. It also stands for a request that only reads.
Check(r) ==
    LET passed == IF Design = "cached" THEN cache # 0 ELSE Holds(cur)
        used == IF Design = "cached" THEN cache ELSE cur
    IN
    /\ phase[r] = "new"
    /\ phase' = [phase EXCEPT ![r] = IF passed THEN "admitted" ELSE "refused"]
    /\ grant' = [grant EXCEPT ![r] = used]
    /\ lateRead' = (lateRead \/ (passed /\ Late(used)))
    /\ UNCHANGED <<row, cache, lateWrite, lateJob>>

Recheck(r) ==
    CASE Design = "fixed" -> Holds(grant[r])
      [] Design = "naive" -> Holds(cur)
      [] OTHER -> TRUE

Commit(r) ==
    /\ phase[r] = "admitted"
    /\ phase' = [phase EXCEPT ![r] = IF Recheck(r) THEN "queued" ELSE "refused"]
    /\ lateWrite' = (lateWrite \/ (Recheck(r) /\ Late(grant[r])))
    /\ UNCHANGED <<row, cache, grant, lateRead, lateJob>>

RunJob(r) ==
    /\ phase[r] = "queued"
    /\ phase' = [phase EXCEPT ![r] = IF Recheck(r) THEN "done" ELSE "cancelled"]
    /\ lateJob' = (lateJob \/ (Recheck(r) /\ Late(grant[r])))
    /\ UNCHANGED <<row, cache, grant, lateRead, lateWrite>>

Change(allowed) ==
    /\ status[cur] = "active"
    /\ allow' = [allow EXCEPT ![cur] = allowed]
    /\ UNCHANGED <<cur, status, ended, cache, phase, grant, late>>

Revoke ==
    /\ status[cur] \in {"active", "expired"}
    /\ status' = [status EXCEPT ![cur] = "revoked"]
    /\ ended' = ended \cup {cur}
    /\ UNCHANGED <<cur, allow, cache, phase, grant, late>>

Expire ==
    /\ status[cur] = "active"
    /\ status' = [status EXCEPT ![cur] = "expired"]
    /\ ended' = ended \cup {cur}
    /\ UNCHANGED <<cur, allow, cache, phase, grant, late>>

\* The new grant has the default permissions, which never include a write.
Reconnect ==
    /\ status[cur] \in {"revoked", "expired"}
    /\ cur < MaxGrants
    /\ cur' = cur + 1
    /\ status' = [status EXCEPT ![cur'] = "active"]
    /\ allow' = [allow EXCEPT ![cur'] = FALSE]
    /\ UNCHANGED <<ended, cache, phase, grant, late>>

Next ==
    \/ Fill
    \/ \E r \in Requests : Check(r) \/ Commit(r) \/ RunJob(r)
    \/ \E allowed \in BOOLEAN : Change(allowed)
    \/ Revoke
    \/ Expire
    \/ Reconnect

Spec == Init /\ [][Next]_vars

NoReadAfterRevoke == ~lateRead
NoWriteAfterRevoke == ~lateWrite
NoJobAfterRevoke == ~lateJob
=============================================================================
