-------------------------- MODULE BffSessionFamily --------------------------
\* M-03: one BFF session family, its refresh rotation and the ways it ends.
\* Guards: rust/crates/baukit-auth/src/browser_session/service.rs
\* Guards: rust/crates/baukit-auth/src/browser_session/service/rotation.rs
\* Guards: rust/crates/baukit-auth/src/browser_session/service/rotation/owned.rs
\* Guards: rust/crates/baukit-auth/src/browser_session/store.rs
\* Guards: rust/crates/baukit-auth/src/browser_session/store/answers.rs
\* Mutant: models/BffSessionFamily/BffSessionFamily.tla: `THEN "detached" ELSE "rotated"` -> `THEN "rotated" ELSE "rotated"`
\* Mutant: models/BffSessionFamily/BffSessionFamily.tla: `THEN \A j \in (k + 1)..nrows : ~used[j]` -> `THEN k + 1 = nrows` with BffSessionFamily_failed_commit_fixed
\* Mutant: models/BffSessionFamily/BffSessionFamily.tla: `THEN \A j \in (k + 1)..nrows : ~used[j]` -> `THEN TRUE` with BffSessionFamily_crash_fixed
\* Mutant: models/BffSessionFamily/BffSessionFamily.tla: `ELSE famRevoked' = TRUE /\ UNCHANGED gone` -> `ELSE UNCHANGED <<famRevoked, gone>>`
\* Mutant: models/BffSessionFamily/BffSessionFamily.tla: `Reserves == Design \in {"fixed", "one_look"}` -> `Reserves == FALSE` with BffSessionFamily_outages_fixed
\* Mutant: models/BffSessionFamily/BffSessionFamily.tla: `SecondLookRevokes == Design = "one_look"` -> `SecondLookRevokes == TRUE`
\* Mutant: models/BffSessionFamily/BffSessionFamily.tla: `/\ pc[t] = "again" \* it arrived earlier` -> `/\ Looking(t)` with BffSessionFamily_copied_cookie_fixed
\* Mutant: models/BffSessionFamily/BffSessionFamily.tla: `/\ ~Ended \* hold finds the head` -> `/\ TRUE` with BffSessionFamily_outages_fixed
\* Mutant: models/BffSessionFamily/BffSessionFamily.tla: `Reserves /\ nextFam = "none"` -> `FALSE` with BffSessionFamily_outages_fixed
\* Mutant: models/BffSessionFamily/BffSessionFamily.tla: `Reserves /\ nextFam = "none"` -> `Reserves` with BffSessionFamily_outages_fixed
\* Mutant: models/BffSessionFamily/BffSessionFamily.tla: `Proves == Min(age, 1)` -> `Proves == age` with BffSessionFamily_outages_fixed
\* Omits: rust/crates/baukit-auth/src/browser_session/store.rs::erase_subject_browser_sessions (waits for the open transactions of the subject, erasure_tests.rs covers it)
\* Synced: 6f6618d97152f4b0ce54a60439acf0cb297f6abd
(* One BFF session family, the IdP's refresh-token family with reuse
   detection, and an honest browser with several tabs sharing one cookie jar.
   See README.md for the mapping to baukit-auth browser_session. *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Tabs,
    MaxRows,        \* bound on session rows (rotations + 1)
    Design,         \* "current", "second_family", "one_recovery",
                    \* "unreserved", "one_look" or "fixed"
    ResponseLoss,   \* the browser may lose a response after the store committed
    GraceCanLapse,  \* the 10 s replay grace may pass before the browser retries
    CapCanLapse,    \* so may the 5 minutes of LOST_RESPONSE_CAP
    CopiedCookies,  \* somebody who copied cookies refreshes with them
    CommitFails,    \* the commit of a rotated token may fail and is retried
    ProcessDies,    \* the process may end before it stored a rotated token
    Window,         \* how many looks a challenge stands
    Outages,        \* how often the database goes away
    AnswerTicks     \* ticks of a reachable database that an owner needs to answer

ASSUME Design \in {"current", "second_family", "one_recovery", "unreserved",
                  "one_look", "fixed"}
ASSUME /\ ResponseLoss \in BOOLEAN /\ GraceCanLapse \in BOOLEAN
       /\ CapCanLapse \in BOOLEAN /\ CopiedCookies \in BOOLEAN
       /\ CommitFails \in BOOLEAN /\ ProcessDies \in BOOLEAN
ASSUME Window \in Nat \ {0} /\ Outages \in Nat /\ AnswerTicks \in Nat \ {0}

Rows == 1..MaxRows
None == "none"

\* The owner of a reservation whose process is gone.
Lost == "lost"

\* The service commits a reservation before it calls the IdP.
Reserves == Design \in {"fixed", "one_look"}

\* A request that was held up treats its cookie as if it had just arrived, so a
\* newer cookie that was used meanwhile makes it a reuse.
SecondLookRevokes == Design = "one_look"

VARIABLES
    idpCur,       \* the IdP's only valid refresh token (tokens are 1, 2, ...)
    idpRevoked,   \* the IdP revoked the token family
    nrows,        \* rows 1..nrows exist; row k rotated to k + 1 when k < nrows
    rowTok,       \* refresh token sealed in each row
    graceOpen,    \* the head k still serves its grace access token to a replay
    used,         \* a refresh with row k's cookie got an access token
    famRevoked,   \* revoked_at set on the family (the user is logged out)
    lock,         \* tab holding the row lock (FOR UPDATE), or None
    cookie,       \* row the cookie jar points at, 0 for none of this family
    pc,           \* tab -> "idle", "locked", "waiting", "again", "rotated",
                  \* "detached", "retrying"
    newTok,       \* tab -> token the IdP returned to this request
    loggedOut,    \* set when a refresh is refused and the family ends
    accessAfterRevoke,
    newestUsed,   \* the newest row whose cookie got an access token
    staleAccess,  \* a cookie older than newestUsed got an access token
    gone,         \* the family's rows are deleted
    left,         \* how the family was left: "none", "logout", "copied_logout"
                  \* or "signin"
    presented,    \* tab -> row whose cookie the tab's running refresh brought
    pending,      \* tab whose reservation of the head stands, None or Lost
    storedAfterEnd, \* a row was stored after the family ended
    nextFam       \* the user's next family: "none", "live", or "ended" when
                  \* this one ended the IdP session that the two share

VARIABLES
    away,         \* the database answers nobody
    outages,      \* how often it went away
    window,       \* what the last look left of the challenge, Calm without one
    age,          \* ticks since the last look
    waited        \* ticks in which the owner could have answered

challenge == <<window, age, waited>>
database == <<away, outages>>
Calm == Window + 1

ending == <<gone, left, storedAfterEnd, nextFam>>
rotation == <<presented, pending>>
grants == <<used, newestUsed, staleAccess>>

vars == <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked, lock,
          cookie, pc, newTok, loggedOut, accessAfterRevoke, used, newestUsed,
          staleAccess, gone, left, presented, pending, storedAfterEnd,
          nextFam, away, outages, window, age, waited>>

\* VIEW of the large configurations: no action reads the cookie that an ended
\* request brought, or a new token that is stored or given up.
Relevant ==
    <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked, lock, cookie,
      pc, loggedOut, accessAfterRevoke, grants, ending, pending, database,
      challenge,
      [t \in Tabs |-> IF pc[t] = "idle" THEN 0 ELSE presented[t]],
      [t \in Tabs |-> IF pc[t] \in {"rotated", "detached", "retrying"}
                      THEN newTok[t] ELSE 0]>>

Init ==
    /\ idpCur = 1
    /\ idpRevoked = FALSE
    /\ nrows = 1
    /\ rowTok = [k \in Rows |-> IF k = 1 THEN 1 ELSE 0]
    /\ graceOpen = [k \in Rows |-> FALSE]
    /\ used = [k \in Rows |-> FALSE]
    /\ newestUsed = 0
    /\ staleAccess = FALSE
    /\ famRevoked = FALSE
    /\ lock = None
    /\ cookie = 1
    /\ pc = [t \in Tabs |-> "idle"]
    /\ newTok = [t \in Tabs |-> 0]
    /\ loggedOut = FALSE
    /\ accessAfterRevoke = FALSE
    /\ gone = FALSE
    /\ left = "none"
    /\ presented = [t \in Tabs |-> 0]
    /\ pending = None
    /\ storedAfterEnd = FALSE
    /\ nextFam = "none"
    /\ away = FALSE
    /\ outages = 0
    /\ window = Calm
    /\ age = 0
    /\ waited = 0

Ended == famRevoked \/ gone

Rotated(k) == k < nrows

\* unused_head: no cookie issued after row k got an access token, so every one
\* of those responses may be lost. Before, only the direct successor counted.
LaterUnused(k) ==
    IF Design \in {"fixed", "one_look", "unreserved"}
    THEN \A j \in (k + 1)..nrows : ~used[j]
    ELSE k + 1 = nrows

\* mark_presented: a refresh with row k's cookie gets an access token.
Grant(k) ==
    /\ used' = [used EXCEPT ![k] = TRUE]
    /\ newestUsed' = IF k > newestUsed THEN k ELSE newestUsed
    /\ staleAccess' = (staleAccess \/ k < newestUsed)

\* revoke_at_idp on the head's token. After a rotation that is not stored yet
\* that is an old token, and nobody here knows the new one.
HeadRevokedAtIdp == idpRevoked \/ rowTok[nrows] = idpCur

RevokeFamily ==
    /\ famRevoked' = TRUE
    /\ idpRevoked' = HeadRevokedAtIdp
    /\ loggedOut' = TRUE

\* InvalidGrant: the IdP had ended its session, or a token that it had rotated
\* came back and it ends the session now.
RefusedByIdp ==
    /\ famRevoked' = TRUE
    /\ idpRevoked' = TRUE
    /\ loggedOut' = TRUE

Min(a, b) == IF a < b THEN a ELSE b

\* How much of the window a look proves: the time since the last one, but no
\* more than one tick, because the database may have been away in between.
Proves == Min(age, 1)

Challenged == window # Calm
Lapsed == Challenged /\ window <= Proves

\* No other request's reservation of the head stands.
MayReserve == pending = None \/ Lapsed

\* The look of a refresh that just arrived, or of one that waited.
Looking(t) == pc[t] \in {"locked", "again"}

\* The tab can send its next request. The one that waits may end with a 503.
Free(t) == pc[t] \in {"idle", "waiting"}

\* step: a refresh with row k's cookie wants the IdP to rotate the head.
WantsRotation(k) == ~Rotated(k) \/ (LaterUnused(k) /\ ~graceOpen[nrows])

\* refresh: begin, locked_match (FOR UPDATE on the cookie's row).
Begin(t) ==
    /\ Free(t)
    /\ lock = None
    /\ cookie # 0
    /\ ~famRevoked
    /\ ~gone
    /\ lock' = t
    /\ pc' = [pc EXCEPT ![t] = "locked"]
    /\ presented' = [presented EXCEPT ![t] = cookie]
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, pending,
                   grants, ending>>

\* A refresh arrives and is held up before its first look, because it waits for a
\* connection, for its turn or for the lock. The service keeps the time of the
\* arrival. A cookie that is a reuse by then takes Begin.
\* trace: not observed (a refresh logs its first line when it looks)
Arrive(t) ==
    /\ pc[t] = "idle"
    /\ cookie # 0
    /\ ~Ended
    /\ ~Rotated(cookie) \/ LaterUnused(cookie)
    /\ pc' = [pc EXCEPT ![t] = "waiting"]
    /\ presented' = [presented EXCEPT ![t] = cookie]
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   lock, cookie, newTok, loggedOut, accessAfterRevoke, pending,
                   grants, ending>>

Unlock(t) == lock' = None /\ pc' = [pc EXCEPT ![t] = "idle"]

\* reserve: another request's reservation of the head stands. The refresh gives
\* its locks back and waits.
BackOff(t) ==
    /\ Looking(t)
    /\ WantsRotation(presented[t])
    /\ ~MayReserve
    /\ lock' = None
    /\ pc' = [pc EXCEPT ![t] = "waiting"]
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, rotation,
                   grants, ending>>

\* The next look of a refresh that waits, or the first one if it was held up. Its cookie stays the one it brought,
\* although the browser may have got a newer one since.
LookAgain(t) ==
    /\ pc[t] = "waiting"
    /\ lock = None
    /\ ~Ended
    /\ lock' = t
    /\ pc' = [pc EXCEPT ![t] = "again"]
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, rotation,
                   grants, ending>>

\* The refresh arrived while its cookie could still rotate, and now it cannot,
\* because a newer one was used or the cap passed. So it proves no theft. It answers 503 without a token and leaves the family alone.
GiveWay(t) ==
    /\ ~SecondLookRevokes
    /\ pc[t] = "again" \* it arrived earlier
    /\ Rotated(presented[t])
    /\ \/ ~LaterUnused(presented[t])
       \/ CapCanLapse /\ ~graceOpen[nrows]
    /\ Unlock(t)
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, rotation,
                   grants, ending>>

\* The same request at the end of its polls. It challenges the reservation, or
\* takes the time that the look proves off the window, and commits that.
\* trace: not observed (the traced process always answers, and a look logs nothing)
Look(t) ==
    /\ Looking(t)
    /\ WantsRotation(presented[t])
    /\ ~MayReserve
    /\ Unlock(t)
    /\ window' = IF Challenged THEN window - Proves ELSE Window
    /\ age' = 0
    /\ waited' = IF Challenged THEN waited ELSE 0
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, rotation,
                   grants, ending, database>>

\* release: the IdP did not get the token of the request that took over. The
\* reservation is its earlier owner's again, with a new challenge, so an owner
\* that is alive after all can still answer.
\* trace: not observed (no traced reservation lapses)
PutBack(t) ==
    /\ Looking(t)
    /\ Lapsed
    /\ ~Rotated(presented[t]) \/ LaterUnused(presented[t])
    /\ Unlock(t)
    /\ window' = Window
    /\ age' = 0
    /\ waited' = 0
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, rotation,
                   grants, ending, database>>

\* row.rotated_to is set: replay. While no later cookie was used, the head's
\* access token is served within its grace, with no cookie. The family is
\* revoked when a later cookie was used, or past the cap.
Replay(t) ==
    /\ Looking(t)
    /\ Rotated(presented[t])
    /\ IF LaterUnused(presented[t]) /\ graceOpen[nrows]
       THEN /\ accessAfterRevoke' = (accessAfterRevoke \/ famRevoked)
            /\ Grant(presented[t])
            /\ UNCHANGED <<famRevoked, idpRevoked, loggedOut>>
       ELSE /\ pc[t] = "locked" \/ SecondLookRevokes
            /\ CapCanLapse \/ ~LaterUnused(presented[t])
            /\ RevokeFamily
            /\ UNCHANGED <<accessAfterRevoke, grants>>
    /\ Unlock(t)
    /\ UNCHANGED <<idpCur, nrows, rowTok, graceOpen, cookie, newTok, rotation,
                   ending>>

\* The outcome of idp.refresh with the head's token. A stale token trips reuse
\* detection. The reservation is committed before the call, and the call runs
\* under the locks again. Until the IdP rotated, a crash leaves nothing behind
\* but the reservation, so the model takes both in one step.
AtIdp(t, rotated) ==
    IF idpRevoked \/ rowTok[nrows] # idpCur
    THEN /\ RefusedByIdp
         /\ Unlock(t)
         /\ pending' = None
         /\ UNCHANGED <<idpCur, newTok>>
    ELSE /\ idpCur' = idpCur + 1
         /\ newTok' = [newTok EXCEPT ![t] = idpCur + 1]
         /\ pc' = [pc EXCEPT ![t] = rotated]
         /\ pending' = IF Reserves THEN t ELSE None
         /\ UNCHANGED <<idpRevoked, famRevoked, loggedOut, lock>>

\* idp.refresh(stored token) of the presented head.
IdpRefresh(t) ==
    /\ Looking(t)
    /\ ~Rotated(presented[t])
    /\ nrows < MaxRows
    /\ MayReserve
    /\ AtIdp(t, IF Design # "current" THEN "detached" ELSE "rotated")
    /\ UNCHANGED <<nrows, rowTok, graceOpen, cookie, accessAfterRevoke,
                   presented, grants, ending>>

\* store: insert successor, mark_rotated, commit. The browser gets the new
\* cookie unless the response is lost. The rotated row loses its grace, and the
\* reservation goes. A retry takes the locks and looks at the family again.
CommitStore(t, delivered) ==
    /\ \/ pc[t] \in {"rotated", "detached"}
       \/ /\ pc[t] = "retrying"
          /\ lock = None
          /\ ~Ended \* hold finds the head
    /\ delivered \/ ResponseLoss
    /\ nrows' = nrows + 1
    /\ rowTok' = [rowTok EXCEPT ![nrows + 1] = newTok[t]]
    /\ graceOpen' = [k \in Rows |-> k = nrows + 1]
    /\ Grant(presented[t])
    /\ cookie' = IF delivered THEN nrows + 1 ELSE cookie
    /\ accessAfterRevoke' = (accessAfterRevoke \/ (delivered /\ famRevoked))
    /\ storedAfterEnd' = (storedAfterEnd \/ Ended)
    /\ pending' = None
    /\ Unlock(t)
    /\ UNCHANGED <<idpCur, idpRevoked, famRevoked, newTok, loggedOut, presented,
                   gone, left, nextFam>>

\* The commit fails after the IdP rotated. The transaction and its locks are
\* gone, and this request alone knows the new token. It tries again, first
\* while the browser waits and then in the background.
StoreFailed(t) ==
    /\ CommitFails
    /\ pc[t] = "detached"
    /\ pc' = [pc EXCEPT ![t] = "retrying"]
    /\ lock' = None
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, rotation,
                   grants, ending>>

\* signed_in_since: nobody signed in again since the family ended, so no other
\* family can share its IdP session. Without a reservation the code only gave
\* up.
RevokesUnstored == Reserves /\ nextFam = "none"

\* store_again finds that the family ended meanwhile. It stores nothing and
\* revokes the new token at the IdP. Single sign-on gave the next family the
\* same IdP session, so a revocation would end that one too.
StoreAbandoned(t) ==
    /\ pc[t] = "retrying"
    /\ lock = None
    /\ Ended
    /\ pc' = [pc EXCEPT ![t] = "idle"]
    /\ pending' = None
    /\ idpRevoked' = (idpRevoked \/ RevokesUnstored)
    /\ nextFam' = IF RevokesUnstored /\ nextFam = "live" THEN "ended" ELSE nextFam
    /\ UNCHANGED <<idpCur, nrows, rowTok, graceOpen, famRevoked, lock, cookie,
                   newTok, loggedOut, accessAfterRevoke, presented, grants,
                   gone, left, storedAfterEnd>>

\* The task of the owner's process withdraws the challenge. It takes no lock of
\* the family, so nothing but an outage keeps it from that.
\* trace: not observed (the answering task logs nothing)
Answer ==
    /\ pending \in Tabs
    /\ Challenged
    /\ window' = Calm
    /\ age' = 0
    /\ waited' = 0
    /\ UNCHANGED <<lock, pc, idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, rotation,
                   grants, ending, database>>

\* Time passes while a challenge stands. An owner whose process lives answers
\* within AnswerTicks in which the database is there without a break.
\* trace: not observed (time is no step of the service)
Tick ==
    /\ Challenged
    /\ age < Window
    /\ ~away /\ pending \in Tabs => waited < AnswerTicks
    /\ age' = age + 1
    /\ waited' = IF away THEN 0 ELSE Min(waited + 1, AnswerTicks)
    /\ UNCHANGED <<lock, pc, idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, rotation,
                   grants, ending, window, database>>

\* The database goes away. It ends the open transactions, or it only stops and
\* they go on later. An owner that rotated keeps its token.
\* trace: not observed (an outage is no step of the service)
GoAway ==
    /\ ~away
    /\ outages < Outages
    /\ away' = TRUE
    /\ outages' = outages + 1
    /\ waited' = 0
    /\ \/ UNCHANGED <<lock, pc>>
       \/ /\ lock' = None
          /\ pc' = [t \in Tabs |-> CASE Looking(t) -> "idle"
                                     [] pc[t] = "detached" -> "retrying"
                                     [] OTHER -> pc[t]]
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, rotation,
                   grants, ending, window, age>>

\* trace: not observed (the end of an outage is no step of the service)
ComeBack ==
    /\ away
    /\ away' = FALSE
    /\ UNCHANGED <<lock, pc, idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, rotation,
                   grants, ending, challenge, outages>>

\* The process ends before it stored the token, or it gives up. The database
\* releases the locks. The reservation stays and lapses once another request
\* challenges it.
\* trace: not observed (a dead process logs nothing)
Crash(t) ==
    /\ ProcessDies
    /\ pc[t] \in {"detached", "retrying"}
    /\ pc' = [pc EXCEPT ![t] = "idle"]
    /\ lock' = IF lock = t THEN None ELSE lock
    /\ pending' = IF Reserves THEN Lost ELSE None
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, presented,
                   grants, ending>>

\* Current design only: the client disconnects after the IdP rotated. The future
\* is dropped and the transaction rolls back. In the fixed design the store runs
\* in a detached task, so this step does not exist.
\* trace: not observed (current design only; the trace checks the fixed design, which has no such step)
CancelAfterRotate(t) ==
    /\ pc[t] = "rotated"
    /\ Unlock(t)
    /\ pending' = IF Reserves THEN Lost ELSE None
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   cookie, newTok, loggedOut, accessAfterRevoke, presented,
                   grants, ending>>

\* replay finds an unused head (fixed design). No cookie after the presented
\* one was used and the head's grace has passed (may_recover). The IdP
\* refreshes the head's token inside the open transaction and CommitStore
\* stores the rotation. may_recover also requires LOST_RESPONSE_CAP not to
\* have passed since the presented row was replaced; past the cap the same
\* state takes Replay, which revokes, so with CapCanLapse both are enabled.
\* An IdP refusal revokes the family, as in IdpRefresh.
RecoverHead(t) ==
    /\ Design # "current"
    /\ Looking(t)
    /\ Rotated(presented[t])
    /\ LaterUnused(presented[t])
    /\ ~graceOpen[nrows]
    /\ nrows < MaxRows
    /\ MayReserve
    /\ AtIdp(t, "detached")
    /\ UNCHANGED <<nrows, rowTok, graceOpen, cookie, accessAfterRevoke,
                   presented, grants, ending>>

GraceLapse(k) ==
    /\ GraceCanLapse
    /\ graceOpen[k]
    /\ graceOpen' = [graceOpen EXCEPT ![k] = FALSE]
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, famRevoked, lock, cookie,
                   pc, newTok, loggedOut, accessAfterRevoke, rotation, grants,
                   ending>>

\* A response that looked lost reaches the browser after all and sets the
\* cookie of row k. One that arrives after the browser used or sent a later
\* cookie is left out: it puts an old cookie back, and once the later one got an
\* access token the next refresh is a reuse.
\* trace: not observed (the driver drops a lost response for good)
LateDelivery(k) ==
    /\ ResponseLoss
    /\ lock = None
    /\ cookie # 0
    /\ 1 < k
    /\ k <= nrows
    /\ k # cookie
    /\ \A j \in (k + 1)..nrows : ~used[j]
    /\ \A t \in Tabs : pc[t] \in {"waiting", "retrying"} => presented[t] <= k
    /\ cookie' = k
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   lock, pc, newTok, loggedOut, accessAfterRevoke, rotation,
                   grants, ending>>

\* Somebody refreshes with a copy of row k's cookie. The whole refresh is one
\* step, because it holds the locks until it commits. It waits for the
\* reservation of another request, as a tab does. When it gives way after that,
\* it got nothing and changed nothing, which is no step.
\* trace: not observed (the driver refreshes with the browser's cookie only)
CopiedCookieRefresh(k) ==
    /\ CopiedCookies
    /\ lock = None
    /\ k <= nrows
    /\ ~famRevoked
    /\ ~gone
    /\ IF Rotated(k) /\ LaterUnused(k) /\ graceOpen[nrows]
       THEN /\ Grant(k)
            /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen,
                           famRevoked, loggedOut, pending>>
       ELSE \/ /\ ~Rotated(k) \/ LaterUnused(k)
               /\ MayReserve
               /\ ~idpRevoked
               /\ rowTok[nrows] = idpCur
               /\ nrows < MaxRows
               /\ pending' = None
               /\ idpCur' = idpCur + 1
               /\ nrows' = nrows + 1
               /\ rowTok' = [rowTok EXCEPT ![nrows + 1] = idpCur + 1]
               /\ graceOpen' = [j \in Rows |-> j = nrows + 1]
               /\ Grant(k)
               /\ UNCHANGED <<idpRevoked, famRevoked, loggedOut>>
            \/ /\ ~Rotated(k) \/ LaterUnused(k)
               /\ MayReserve
               /\ idpRevoked \/ rowTok[nrows] # idpCur
               /\ RefusedByIdp
               /\ pending' = None
               /\ UNCHANGED <<idpCur, nrows, rowTok, graceOpen, grants>>
            \/ /\ Rotated(k)
               /\ CapCanLapse \/ ~LaterUnused(k)
               /\ RevokeFamily
               /\ UNCHANGED <<idpCur, nrows, rowTok, graceOpen, grants, pending>>
    /\ UNCHANGED <<lock, cookie, pc, newTok, accessAfterRevoke, presented,
                   ending>>

\* Row k is the family head, or no later cookie was used and the head is in its grace.
IsCurrent(k) == ~Rotated(k) \/ (LaterUnused(k) /\ graceOpen[nrows])

\* may_recover: no later cookie was used, so those responses may be lost.
\* inCap: LOST_RESPONSE_CAP has not passed.
BeforeUnusedHead(k, inCap) == LaterUnused(k) /\ ~graceOpen[nrows] /\ inCap

\* logout: every cookie of the family ends it and revokes its head's token at
\* the IdP. The rows go, except when the cookie is a reuse (a later one was used
\* or the cap passed): then they stay revoked, as after a Replay.
EndByLogout(k, inCap) ==
    /\ IF IsCurrent(k) \/ BeforeUnusedHead(k, inCap)
       THEN gone' = TRUE /\ UNCHANGED famRevoked
       ELSE famRevoked' = TRUE /\ UNCHANGED gone
    /\ idpRevoked' = HeadRevokedAtIdp

Logout(t, inCap) ==
    /\ inCap \/ CapCanLapse
    /\ Free(t)
    /\ lock = None
    /\ cookie # 0
    /\ ~famRevoked
    /\ ~gone
    /\ EndByLogout(cookie, inCap)
    /\ cookie' = 0
    /\ left' = "logout"
    /\ UNCHANGED <<idpCur, nrows, rowTok, graceOpen, lock, pc, newTok,
                   loggedOut, accessAfterRevoke, rotation, grants,
                   storedAfterEnd, nextFam>>

\* logout by somebody who copied a cookie the browser has replaced since. It
\* ends the family, as a refresh with that copy would.
CopiedCookieLogout(k, inCap) ==
    /\ inCap \/ CapCanLapse
    /\ k \in Rows
    /\ lock = None
    /\ Rotated(k)
    /\ ~famRevoked
    /\ ~gone
    /\ EndByLogout(k, inCap)
    /\ left' = "copied_logout"
    /\ UNCHANGED <<idpCur, nrows, rowTok, graceOpen, lock, cookie, pc, newTok,
                   loggedOut, accessAfterRevoke, rotation, grants,
                   storedAfterEnd, nextFam>>

\* exchange with this family's cookie: the insert of the next family revokes
\* this one in the same transaction. The token stays valid at the IdP, but no
\* row holds it any more.
SignIn(t) ==
    /\ Free(t)
    /\ lock = None
    /\ cookie # 0
    /\ ~famRevoked
    /\ ~gone
    /\ famRevoked' = (Design # "second_family")
    /\ cookie' = 0
    /\ left' = "signin"
    /\ nextFam' = "live"
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, lock, pc,
                   newTok, loggedOut, accessAfterRevoke, rotation, grants,
                   gone, storedAfterEnd>>

\* exchange after this family ended. The IdP may answer by single sign-on, so
\* the next family has the same IdP session.
\* trace: not observed (the exchange logs nothing for a family that is gone)
SignInAgain ==
    /\ Ended
    /\ nextFam = "none"
    /\ lock = None
    /\ nextFam' = "live"
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   lock, cookie, pc, newTok, loggedOut, accessAfterRevoke,
                   rotation, grants, gone, left, storedAfterEnd>>

\* purge_browser_sessions: a revoked family goes once its retention passed.
Purge ==
    /\ famRevoked
    /\ ~gone
    /\ gone' = TRUE
    /\ UNCHANGED <<idpCur, idpRevoked, nrows, rowTok, graceOpen, famRevoked,
                   lock, cookie, pc, newTok, loggedOut, accessAfterRevoke,
                   rotation, grants, left, storedAfterEnd, nextFam>>

\* A step of the service. Without the database there is none, and a reservation
\* that goes or changes its owner takes its challenge along.
\* trace: not observed (it wraps the steps that Next names, and each of them is mapped or excused)
Served(action) ==
    /\ ~away
    /\ action
    /\ UNCHANGED database
    /\ IF pending' = pending \/ pending' = Lost
       THEN UNCHANGED challenge
       ELSE window' = Calm /\ age' = 0 /\ waited' = 0

Next ==
    \/ \E t \in Tabs :
        \/ Served(\/ Begin(t) \/ Replay(t) \/ IdpRefresh(t) \/ RecoverHead(t)
                  \/ CancelAfterRotate(t) \/ SignIn(t) \/ BackOff(t)
                  \/ Arrive(t) \/ LookAgain(t) \/ GiveWay(t)
                  \/ StoreFailed(t) \/ StoreAbandoned(t) \/ Crash(t))
        \/ \E d \in BOOLEAN : Served(CommitStore(t, d) \/ Logout(t, d))
        \/ ~away /\ (Look(t) \/ PutBack(t))
    \/ \E k \in Rows :
        \/ Served(GraceLapse(k) \/ LateDelivery(k) \/ CopiedCookieRefresh(k))
        \/ \E inCap \in BOOLEAN : Served(CopiedCookieLogout(k, inCap))
    \/ Served(SignInAgain \/ Purge)
    \/ ~away /\ Answer
    \/ Tick \/ GoAway \/ ComeBack

Spec == Init /\ [][Next]_vars

\* For DeadOwnerIsReplaced: browsers go on asking, time passes, and the
\* database stays away for a bounded number of times.
FairSpec ==
    /\ Spec
    /\ WF_vars(ComeBack) /\ WF_vars(Tick)
    /\ \A t \in Tabs :
        /\ SF_vars(Served(Begin(t))) /\ SF_vars(~away /\ Look(t))
        /\ SF_vars(Served(IdpRefresh(t) \/ RecoverHead(t)))
        /\ SF_vars(Served(Replay(t)))
    /\ \A k \in Rows : SF_vars(Served(GraceLapse(k)))

(* Invariants *)

\* At most one live (unrotated, unrevoked) head per family.
OneLiveHead == Cardinality({k \in 1..nrows : ~Rotated(k) /\ ~famRevoked}) <= 1

\* No access token is handed out for a revoked family.
NoAccessForRevokedFamily == ~accessAfterRevoke

\* Once a cookie got an access token, no older cookie gets one.
NoAccessForOlderCookie == ~staleAccess

\* When no refresh is in flight and no reservation stands, the stored head token is the IdP's current
\* token, so the next refresh never presents a rotated token to the IdP.
StoreTracksIdp ==
    (lock = None /\ pending = None /\ ~Ended) => rowTok[nrows] = idpCur

\* The browser is honest and only ever retries, so it is never logged out.
HonestNeverLoggedOut == ~loggedOut

\* A browser has one live family: signing in again ends the previous one.
SignInEndsFamily == left = "signin" => Ended

\* After a logout nobody can refresh the family, here or at the IdP: not the
\* browser whose last responses got lost, and not a thief who holds the head.
\* A rotated token that is not stored yet is known to one request alone, which
\* revokes it, or drops it once the user signed in again.
LogoutEndsFamily ==
    left \in {"logout", "copied_logout"} =>
        Ended /\ (idpRevoked \/ pending # None \/ nextFam # "none")

\* Nothing that this family still does signs the user out of the next one.
NextFamilyStays == nextFam # "ended"

\* A rotation that finishes late brings no ended session back.
EndedStaysEnded == ~storedAfterEnd

\* The purge never deletes a family that a browser still uses.
PurgeKeepsLiveFamily ==
    gone => famRevoked \/ left \in {"logout", "copied_logout"}

\* The reservation of a dead process does not keep the browser out for good.
DeadOwnerIsReplaced ==
    pending = Lost ~> (pending # Lost \/ Ended \/ cookie = 0)

\* A cookie that arrives after a newer one was used ends the family, also when
\* its earlier request was held up and gave way.
ReuseEndsFamily ==
    [][\A t \in Tabs :
        (/\ pc[t] = "locked" /\ pc'[t] # "locked" /\ ~away'
         /\ Rotated(presented[t]) /\ ~LaterUnused(presented[t]))
        => famRevoked']_vars

\* Nobody takes the head from an owner whose process lives.
LiveOwnerKeepsHead ==
    \A t \in Tabs : pc[t] \in {"detached", "retrying"} => pending = t \/ Ended
=============================================================================
