-------------------------- MODULE BffSessionFamily --------------------------
\* M-03: one BFF session family, its refresh rotation and the ways it ends.
\* Guards: rust/crates/baukit-auth/src/browser_session/service.rs
\* Guards: rust/crates/baukit-auth/src/browser_session/store.rs
\* Mutant: models/BffSessionFamily/BffSessionFamily.tla: `THEN "detached" ELSE "rotated"` -> `THEN "rotated" ELSE "rotated"`
\* Synced: c16513ae68bb5e7d306c016a7186bebdc481e550
(* One BFF session family, the IdP's refresh-token family with reuse
   detection, and an honest browser with several tabs sharing one cookie jar.
   See README.md for the mapping to baukit-auth browser_session. *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Tabs,
    MaxRows,        \* bound on session rows (rotations + 1)
    Design,         \* "current", "second_family" or "fixed"
    ResponseLoss,   \* the browser may lose a response after the store committed
    GraceCanLapse   \* the 10 s replay grace may pass before the browser retries

ASSUME Design \in {"current", "second_family", "fixed"}
ASSUME ResponseLoss \in BOOLEAN /\ GraceCanLapse \in BOOLEAN

Rows == 1..MaxRows
None == "none"

VARIABLES
    idpCur,       \* the IdP's only valid refresh token (tokens are 1, 2, ...)
    idpRevoked,   \* the IdP revoked the token family
    nrows,        \* rows 1..nrows exist; row k rotated to k + 1 when k < nrows
    rowTok,       \* refresh token sealed in each row
    graceOpen,    \* row k still serves its grace access token to a replay
    famRevoked,   \* revoked_at set on the family (the user is logged out)
    lock,         \* tab holding the row lock (FOR UPDATE), or None
    cookie,       \* row the cookie jar points at, 0 for none of this family
    pc,           \* tab -> "idle", "locked", "rotated", "detached"
    newTok,       \* tab -> token the IdP returned to this request
    loggedOut,    \* set when the family is revoked
    accessAfterRevoke,
    gone,         \* the family's rows are deleted
    left          \* how the family was left: "none", "logout", "late_logout",
                  \* "copied_logout" or "signin"

ending == <<gone, left>>

vars == <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked, lock,
          cookie, pc, newTok, loggedOut, accessAfterRevoke, gone, left>>

Init ==
    /\ idpCur = 1
    /\ idpRevoked = FALSE
    /\ nrows = 1
    /\ rowTok = [k \in Rows |-> IF k = 1 THEN 1 ELSE 0]
    /\ graceOpen = [k \in Rows |-> FALSE]
    /\ famRevoked = FALSE
    /\ lock = None
    /\ cookie = 1
    /\ pc = [t \in Tabs |-> "idle"]
    /\ newTok = [t \in Tabs |-> 0]
    /\ loggedOut = FALSE
    /\ accessAfterRevoke = FALSE
    /\ gone = FALSE
    /\ left = "none"

Rotated(k) == k < nrows

RevokeFamily ==
    /\ famRevoked' = TRUE
    /\ idpRevoked' = TRUE        \* revoke_at_idp on the head
    /\ loggedOut' = TRUE

\* refresh: begin, locked_match (FOR UPDATE on the cookie's row).
Begin(t) ==
    /\ pc[t] = "idle"
    /\ lock = None
    /\ cookie # 0
    /\ ~famRevoked
    /\ ~gone
    /\ lock' = t
    /\ pc' = [pc EXCEPT ![t] = "locked"]
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, ending>>

Unlock(t) == lock' = None /\ pc' = [pc EXCEPT ![t] = "idle"]

\* row.rotated_to is set: replay. Within grace the successor's access token is
\* served with no cookie; after grace the family is revoked.
Replay(t) ==
    /\ pc[t] = "locked"
    /\ Rotated(cookie)
    /\ IF graceOpen[cookie + 1]
       THEN /\ accessAfterRevoke' = (accessAfterRevoke \/ famRevoked)
            /\ UNCHANGED <<famRevoked, idpRevoked, loggedOut>>
       ELSE RevokeFamily /\ UNCHANGED accessAfterRevoke
    /\ Unlock(t)
    /\ UNCHANGED <<idpCur, nrows, rowTok, graceOpen, cookie, newTok, ending>>

\* idp.refresh(stored token) while the transaction stays open.
IdpRefresh(t) ==
    /\ pc[t] = "locked"
    /\ ~Rotated(cookie)
    /\ nrows < MaxRows
    /\ LET tok == rowTok[cookie] IN
       IF idpRevoked \/ tok # idpCur
       THEN \* InvalidGrant. A stale token also trips reuse detection.
            /\ RevokeFamily
            /\ Unlock(t)
            /\ UNCHANGED <<idpCur, newTok>>
       ELSE /\ idpCur' = idpCur + 1
            /\ newTok' = [newTok EXCEPT ![t] = idpCur + 1]
            /\ pc' = [pc EXCEPT ![t] = IF Design # "current" THEN "detached" ELSE "rotated"]
            /\ UNCHANGED <<idpRevoked, famRevoked, loggedOut, lock>>
    /\ UNCHANGED <<nrows, rowTok, graceOpen, cookie, accessAfterRevoke, ending>>

\* rotate: insert successor, mark_rotated, commit. The browser gets the new
\* cookie unless the response is lost.
CommitStore(t, delivered) ==
    /\ pc[t] \in {"rotated", "detached"}
    /\ delivered \/ ResponseLoss
    /\ nrows' = nrows + 1
    /\ rowTok' = [rowTok EXCEPT ![nrows + 1] = newTok[t]]
    /\ graceOpen' = [graceOpen EXCEPT ![nrows + 1] = TRUE]
    /\ cookie' = IF delivered THEN nrows + 1 ELSE cookie
    /\ accessAfterRevoke' = (accessAfterRevoke \/ (delivered /\ famRevoked))
    /\ Unlock(t)
    /\ UNCHANGED <<idpCur, idpRevoked, famRevoked, newTok, loggedOut, ending>>

\* Current design only: the client disconnects or the commit fails after the
\* IdP rotated. The future is dropped and the transaction rolls back. In the
\* fixed design the store runs in a detached task and retries the commit with
\* the new token, so this step does not exist.
\* trace: not observed (current design only; the trace checks the fixed design, which has no such step)
CancelAfterRotate(t) ==
    /\ pc[t] = "rotated"
    /\ Unlock(t)
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, ending>>

\* replay -> rotate_unused_head (fixed design). The presented row's successor
\* is the head, was never presented (it is not rotated) and its grace has
\* passed (is_unused_head). The IdP refreshes the head's token inside the open
\* transaction and CommitStore stores the rotation. is_unused_head also
\* requires LOST_RESPONSE_CAP not to have passed; past the cap the same state
\* takes Replay, which revokes, so both stay enabled. An IdP refusal is
\* returned as an error without revoking the stored family.
RecoverHead(t) ==
    /\ Design # "current"
    /\ pc[t] = "locked"
    /\ Rotated(cookie)
    /\ cookie + 1 = nrows
    /\ ~graceOpen[nrows]
    /\ nrows < MaxRows
    /\ LET tok == rowTok[nrows] IN
       IF idpRevoked \/ tok # idpCur
       THEN /\ idpRevoked' = TRUE
            /\ loggedOut' = TRUE
            /\ Unlock(t)
            /\ UNCHANGED <<idpCur, newTok>>
       ELSE /\ idpCur' = idpCur + 1
            /\ newTok' = [newTok EXCEPT ![t] = idpCur + 1]
            /\ pc' = [pc EXCEPT ![t] = "detached"]
            /\ UNCHANGED <<idpRevoked, loggedOut, lock>>
    /\ UNCHANGED <<nrows, rowTok, graceOpen, famRevoked, cookie, accessAfterRevoke, ending>>

GraceLapse(k) ==
    /\ GraceCanLapse
    /\ graceOpen[k]
    /\ graceOpen' = [graceOpen EXCEPT ![k] = FALSE]
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, famRevoked, lock, cookie,
                   pc, newTok, loggedOut, accessAfterRevoke, ending>>

\* The browser's session is the family head, or the row it replaced within grace.
IsCurrent == ~Rotated(cookie) \/ graceOpen[cookie + 1]

\* is_unused_head: row k's successor is the head and was never presented, so
\* its response may be lost. inCap: LOST_RESPONSE_CAP has not passed.
BeforeUnusedHead(k, inCap) == k + 1 = nrows /\ ~graceOpen[nrows] /\ inCap

\* logout: delete the family and revoke its head's token at the IdP. A rotated
\* cookie past its grace ends nothing once its successor was used or the cap
\* passed, so a stolen old cookie cannot end a session in use. The response
\* clears the cookie either way. The logout is late when the browser lost more
\* than one response in a row, or the cap passed.
Logout(t, inCap) ==
    /\ inCap \/ GraceCanLapse
    /\ pc[t] = "idle"
    /\ lock = None
    /\ cookie # 0
    /\ ~famRevoked
    /\ ~gone
    /\ IF IsCurrent \/ BeforeUnusedHead(cookie, inCap)
       THEN gone' = TRUE /\ idpRevoked' = TRUE
       ELSE UNCHANGED <<gone, idpRevoked>>
    /\ cookie' = 0
    /\ left' = IF inCap /\ nrows - cookie <= 1 THEN "logout" ELSE "late_logout"
    /\ UNCHANGED <<idpCur, nrows, rowTok, graceOpen, famRevoked, lock, pc,
                   newTok, loggedOut, accessAfterRevoke>>

\* logout by somebody who copied a cookie the browser has replaced since. The
\* server cannot tell a new cookie that got lost from one that was not used
\* yet, so it ends the family in both cases. Once the browser used its new
\* cookie, it ends nothing.
CopiedCookieLogout(k, inCap) ==
    /\ k \in Rows
    /\ lock = None
    /\ Rotated(k)
    /\ ~graceOpen[k + 1]
    /\ ~famRevoked
    /\ ~gone
    /\ IF BeforeUnusedHead(k, inCap)
       THEN gone' = TRUE /\ idpRevoked' = TRUE /\ left' = "copied_logout"
       ELSE UNCHANGED <<gone, idpRevoked, left>>
    /\ UNCHANGED <<idpCur, nrows, rowTok, graceOpen, famRevoked, lock, cookie,
                   pc, newTok, loggedOut, accessAfterRevoke>>

\* exchange with this family's cookie: the insert of the next family revokes
\* this one in the same transaction. The token stays valid at the IdP, but no
\* row holds it any more.
SignIn(t) ==
    /\ pc[t] = "idle"
    /\ lock = None
    /\ cookie # 0
    /\ ~famRevoked
    /\ ~gone
    /\ famRevoked' = (Design # "second_family")
    /\ cookie' = 0
    /\ left' = "signin"
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, lock, pc,
                   newTok, loggedOut, accessAfterRevoke, gone>>

\* purge_browser_sessions: a revoked family goes once its retention passed.
Purge ==
    /\ famRevoked
    /\ ~gone
    /\ gone' = TRUE
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   lock, cookie, pc, newTok, loggedOut, accessAfterRevoke, left>>

Next ==
    \/ \E t \in Tabs :
        \/ Begin(t) \/ Replay(t) \/ IdpRefresh(t) \/ RecoverHead(t)
        \/ CancelAfterRotate(t) \/ SignIn(t)
        \/ \E d \in BOOLEAN : CommitStore(t, d) \/ Logout(t, d)
    \/ \E k \in Rows :
        \/ GraceLapse(k)
        \/ \E inCap \in BOOLEAN : CopiedCookieLogout(k, inCap)
    \/ Purge

Spec == Init /\ [][Next]_vars

(* Invariants *)

\* At most one live (unrotated, unrevoked) head per family.
OneLiveHead == Cardinality({k \in 1..nrows : ~Rotated(k) /\ ~famRevoked}) <= 1

\* No access token is handed out for a revoked family.
NoAccessForRevokedFamily == ~accessAfterRevoke

\* When no refresh is in flight, the stored head token is the IdP's current
\* token, so the next refresh never presents a rotated token to the IdP.
StoreTracksIdp ==
    (lock = None /\ ~famRevoked /\ ~gone) => rowTok[nrows] = idpCur

\* The browser is honest and only ever retries, so it is never logged out.
HonestNeverLoggedOut == ~loggedOut

Ended == famRevoked \/ gone

\* A browser has one live family: signing in again ends the previous one.
SignInEndsFamily == left = "signin" => Ended

\* After a logout nobody can refresh the family, here or at the IdP, also when
\* the response of the last refresh got lost. A late logout may miss it.
LogoutEndsFamily == left = "logout" => Ended /\ idpRevoked

\* The purge never deletes a family that a browser still uses.
PurgeKeepsLiveFamily ==
    gone => famRevoked \/ left \in {"logout", "late_logout", "copied_logout"}

=============================================================================
