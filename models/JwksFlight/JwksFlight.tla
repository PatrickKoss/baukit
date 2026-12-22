----------------------------- MODULE JwksFlight -----------------------------
\* M-14: the single-flight JWKS cache of one process, whose callers can go away.
\* Guards: rust/crates/baukit-auth/src/key_flight.rs
\* Mutant: models/JwksFlight/JwksFlight.tla: `now >= LastNow + Cooldown` -> `now > LastNow` with JwksFlight_long_limit_fixed
\* Omits: rust/crates/baukit-auth/src/key_flight.rs::wait_in_time (the timeout of a waiting request needs a liveness check, the unit tests cover it)
\* Synced: c8142edd7d763f8a5c7b2fda9d6c9cea47b09151
(* Requests verify tokens against one cached key set. A request that finds no
   usable set, or not its key, joins the running fetch or starts one. The HTTP
   server drops a request on a client disconnect or a route timeout. A fetch
   that fails, times out or panics is a failed Finish. One that runs past Limit
   may be replaced, and one can vanish with the runtime that runs it. See
   README.md for the mapping to baukit-auth. *)
EXTENDS Naturals

CONSTANTS
    Requests,
    Fresh,        \* ttl in ticks
    Usable,       \* ttl plus stale grace in ticks
    Cooldown,     \* refresh cooldown in ticks
    Limit,        \* ticks after which another fetch may replace a running one
    MaxTime,
    MaxKid,       \* the provider publishes keys 1..MaxKid, one after the other
    MaxFailures,  \* fetches that may fail or vanish
    Design        \* "current": the caller owns the fetch and stamps the cooldown
                  \* before it. "detached": only moves the fetch to its own task.
                  \* "late_stamp": only stamps the cooldown when the fetch ends.
                  \* "fixed": both, and a miss joins a running fetch before it
                  \* looks at the cooldown.
                  \* "late_lands": fixed, but a replaced fetch still stores its set.
                  \* "vanish_stamps": fixed, but a vanished fetch counts as failed.

Before == {"current", "detached", "late_stamp"}
ASSUME Design \in Before \cup {"fixed", "late_lands", "vanish_stamps"}
Joins == Design \notin Before
LateStamp == Design \notin {"current", "detached"}
Detaches == Design \notin {"current", "late_stamp"}

Never == MaxTime + Cooldown + 1    \* no such time yet
Free == "free"
Detached == "detached"
Bogus == MaxKid + 1                \* a key id the provider never publishes

VARIABLES
    now, kid,            \* the clock and the newest published key
    snapKid, snapAt,     \* the stored set holds keys 1..snapKid (0: no set)
    last, lastOk,        \* last_attempt and whether it brought a set
    attempts,            \* finished fetches, only before the fix
    flight,              \* who waits as leader for the running fetch
    since,               \* the newest published key when that fetch started
    late,                \* the same for a replaced fetch that still runs (0: none)
    pc, rKid, rMode,     \* per request
    rNow, rAtt,          \* time and attempts a request started with, only before the fix
    done, started,       \* ghosts: when the last fetch ended and started
    failures,
    badUnavailable, badUnknown, badBurst, badOlder

vars == <<now, kid, snapKid, snapAt, last, lastOk, attempts, flight, since, late, pc,
          rKid, rMode, rNow, rAtt, done, started, failures, badUnavailable, badUnknown,
          badBurst, badOlder>>
Req == <<pc, rKid, rMode, rNow, rAtt>>
Bad == <<badUnavailable, badUnknown, badBurst, badOlder>>
Cache == <<snapKid, snapAt, last, lastOk, attempts, flight, since, late, done, started,
           failures>>

Init ==
    /\ now = 0 /\ kid = 1 /\ snapKid = 0 /\ snapAt = 0 /\ last = Never
    /\ lastOk = FALSE /\ attempts = 0 /\ flight = Free /\ since = 0 /\ late = 0
    /\ pc = [r \in Requests |-> "idle"]
    /\ rKid = [r \in Requests |-> 0] /\ rMode = [r \in Requests |-> "none"]
    /\ rNow = [r \in Requests |-> 0] /\ rAtt = [r \in Requests |-> 0]
    /\ done = Never /\ started = Never /\ failures = 0
    /\ badUnavailable = FALSE /\ badUnknown = FALSE /\ badBurst = FALSE
    /\ badOlder = FALSE

UsableAt(t) == snapKid # 0 /\ t < snapAt + Usable
Allowed(t) == last = Never \/ t >= last + Cooldown
\* A refusal needs a fetch that ended less than a cooldown before the request.
\* "unknown" is always right for a key id the provider never publishes.
Backed(t) == done # Never /\ t < done + Cooldown
\* The running fetch took too long and counts as failed since it started.
Overdue == Joins /\ flight # Free /\ now >= started + Limit
Running == flight # Free /\ ~Overdue
LastNow == IF Overdue THEN started ELSE last
MayFetch == ~Running /\ (LastNow = Never \/ now >= LastNow + Cooldown)

Mode(k) ==
    IF ~UsableAt(now) THEN "required"
    ELSE IF k > snapKid THEN "unknown"
    ELSE IF now < snapAt + Fresh THEN "fresh" ELSE "stale"

Tick == /\ now < MaxTime /\ now' = now + 1
        /\ UNCHANGED <<kid, Cache, Req, Bad>>
Rotate == /\ kid < MaxKid /\ kid' = kid + 1
          /\ UNCHANGED <<now, Cache, Req, Bad>>

Reset(r) ==
    /\ pc' = [pc EXCEPT ![r] = "idle"]
    /\ rKid' = [rKid EXCEPT ![r] = 0] /\ rMode' = [rMode EXCEPT ![r] = "none"]
    /\ rNow' = [rNow EXCEPT ![r] = 0] /\ rAtt' = [rAtt EXCEPT ![r] = 0]

Refuse(t, k, answer) ==
    /\ badUnavailable' = (badUnavailable \/ (answer = "unavailable" /\ ~Backed(t) /\ ~Overdue))
    /\ badUnknown' = (badUnknown \/ (answer = "unknown" /\ k # Bogus
                                       /\ ~(Backed(t) /\ (lastOk \/ ~Joins))))
    /\ UNCHANGED <<badBurst, badOlder>>

StartFetch(r) ==
    /\ flight' = r /\ started' = now /\ since' = kid
    /\ badBurst' = (badBurst \/ (started # Never /\ now < started + Cooldown))
    /\ UNCHANGED <<snapKid, snapAt, lastOk, attempts, done, failures, badUnavailable,
                   badUnknown, badOlder>>

------------------------------------------------------------------------------
\* The fixed design: `look_up` decides under one lock.

AnswerNow(k) ==
    CASE Mode(k) \in {"fresh", "stale"} -> "key"
      [] Mode(k) = "unknown" -> IF lastOk /\ ~Overdue THEN "unknown" ELSE "unavailable"
      [] Mode(k) = "required" -> "unavailable"

\* No wait: the key is known, or the cooldown runs and no fetch does. After a
\* fetch that failed nobody can tell whether a key id is unknown.
Answer(r, k) ==
    /\ Joins /\ pc[r] = "idle"
    /\ \/ Mode(k) = "fresh"
       \/ Mode(k) = "stale" /\ Running
       \/ ~Running /\ ~MayFetch
    /\ Refuse(now, k, AnswerNow(k))
    /\ UNCHANGED <<now, kid, Cache, Req>>

Join(r, k) ==
    /\ Joins /\ pc[r] = "idle" /\ Running
    /\ Mode(k) \in {"unknown", "required"}
    /\ pc' = [pc EXCEPT ![r] = "wait"]
    /\ rKid' = [rKid EXCEPT ![r] = k] /\ rMode' = [rMode EXCEPT ![r] = Mode(k)]
    /\ UNCHANGED <<now, kid, Cache, rNow, rAtt, Bad>>

\* It may replace an overdue fetch. That one's leader is told "unavailable", and
\* the requests that joined it join the new one.
Lead(r, k) ==
    /\ Joins /\ pc[r] = "idle" /\ MayFetch
    /\ Mode(k) # "fresh"
    /\ pc' = [q \in Requests |-> IF q = r THEN "fetch"
                                 ELSE IF pc[q] = "fetch" THEN "idle" ELSE pc[q]]
    /\ late' = IF Overdue THEN since ELSE late
    /\ rKid' = [q \in Requests |-> IF q = r THEN k ELSE IF pc[q] = "fetch" THEN 0 ELSE rKid[q]]
    /\ rMode' = [q \in Requests |-> IF q = r THEN Mode(k)
                                    ELSE IF pc[q] = "fetch" THEN "none" ELSE rMode[q]]
    /\ StartFetch(r)
    /\ UNCHANGED <<now, kid, last, rNow, rAtt>>

\* What a request that waits for the running fetch hears when it ends.
Hears(r, ok, k) ==
    IF ok THEN (IF rKid[r] <= k THEN "key" ELSE "unknown")
    ELSE IF rMode[r] = "stale" THEN "key" ELSE "unavailable"

------------------------------------------------------------------------------
\* The designs before the fix. A stale refresh is left out.

\* trace: not observed (only designs before the fix take it)
OldStart(r, k) ==
    /\ ~Joins /\ pc[r] = "idle" /\ Mode(k) \in {"unknown", "required"}
    /\ IF Mode(k) = "unknown" /\ ~Allowed(now)
       THEN Refuse(now, k, "unknown") /\ UNCHANGED <<now, kid, Cache, Req>>
       ELSE /\ pc' = [pc EXCEPT ![r] = "wait"]
            /\ rKid' = [rKid EXCEPT ![r] = k] /\ rMode' = [rMode EXCEPT ![r] = Mode(k)]
            /\ rNow' = [rNow EXCEPT ![r] = now] /\ rAtt' = [rAtt EXCEPT ![r] = attempts]
            /\ UNCHANGED <<now, kid, Cache, Bad>>

\* The mutex is free: answer from what the last fetch left, or start one.
\* trace: not observed (only designs before the fix take it)
OldAcquire(r) ==
    /\ ~Joins /\ pc[r] = "wait" /\ flight = Free
    /\ LET waited == attempts # rAtt[r]
           usable == UsableAt(rNow[r])
           hit == rKid[r] <= snapKid /\ (rMode[r] = "unknown" \/ usable)
       IN IF waited \/ ~Allowed(rNow[r])
          THEN /\ Reset(r)
               /\ IF waited /\ hit THEN UNCHANGED Bad
                  ELSE Refuse(rNow[r], rKid[r],
                              IF rMode[r] = "required" /\ (~waited \/ ~usable)
                              THEN "unavailable" ELSE "unknown")
               /\ UNCHANGED <<now, kid, Cache>>
          ELSE /\ pc' = [pc EXCEPT ![r] = "fetch"]
               /\ last' = IF LateStamp THEN last ELSE rNow[r]
               /\ StartFetch(r)
               /\ UNCHANGED <<now, kid, late, rKid, rMode, rNow, rAtt>>

------------------------------------------------------------------------------
\* The fetch ends and answers its leader, and everyone who joined it. The
\* provider wrote the set, with keys 1..k, at any time since the fetch started.
Finish(ok, k) ==
    /\ flight # Free /\ k \in since..kid
    /\ ok \/ failures < MaxFailures
    /\ failures' = IF ok THEN failures ELSE failures + 1
    /\ attempts' = IF Joins THEN attempts ELSE attempts + 1
    /\ done' = now
    /\ last' = IF LateStamp THEN now ELSE last
    /\ lastOk' = ok
    /\ snapKid' = IF ok THEN k ELSE snapKid
    /\ snapAt' = IF ~ok THEN snapAt ELSE IF Overdue THEN started ELSE now
    /\ flight' = Free /\ since' = 0
    /\ IF Joins
       THEN /\ pc' = [r \in Requests |-> "idle"]
            /\ rKid' = [r \in Requests |-> 0] /\ rMode' = [r \in Requests |-> "none"]
            /\ UNCHANGED <<rNow, rAtt>>
       ELSE IF flight \in Requests THEN Reset(flight) ELSE UNCHANGED Req
    /\ UNCHANGED <<now, kid, late, started, Bad>>

\* A replaced fetch ends. Its set is older than the one that replaced it may be.
\* trace: not observed (the driver's replaced fetches stop when they are replaced)
LateFinish(k) ==
    /\ late # 0 /\ k \in late..kid /\ late' = 0
    /\ IF Design = "late_lands"
       THEN snapKid' = k /\ snapAt' = now /\ badOlder' = (badOlder \/ k < snapKid)
       ELSE UNCHANGED <<snapKid, snapAt, badOlder>>
    /\ UNCHANGED <<now, kid, last, lastOk, attempts, flight, since, done, started, failures,
                   Req, badUnavailable, badUnknown, badBurst>>

\* The runtime that ran the fetch ends, and its leader with it. Requests on other
\* runtimes look up again, and one of them starts a fetch. An overdue fetch counts
\* as failed only when a lookup `noticed` it before.
\* trace: not observed (the driver has one runtime)
Vanish(noticed) ==
    /\ Joins /\ flight # Free /\ failures < MaxFailures
    /\ noticed => Overdue
    /\ failures' = failures + 1
    /\ last' = IF Design = "vanish_stamps" THEN now ELSE IF noticed THEN started ELSE last
    /\ lastOk' = (lastOk /\ ~noticed)
    /\ flight' = Free /\ since' = 0
    /\ started' = IF noticed THEN started ELSE Never
    /\ pc' = [r \in Requests |-> "idle"]
    /\ rKid' = [r \in Requests |-> 0] /\ rMode' = [r \in Requests |-> "none"]
    /\ done' = IF noticed THEN started ELSE done
    /\ UNCHANGED <<now, kid, snapKid, snapAt, attempts, late, rNow, rAtt, Bad>>

\* The server drops the request, or it waited for its limit. A fetch it owns stops with it.
Cancel(r) ==
    /\ pc[r] \in {"wait", "fetch"}
    /\ Reset(r)
    /\ flight' = IF pc[r] = "wait" THEN flight ELSE IF Detaches THEN Detached ELSE Free
    /\ UNCHANGED <<now, kid, snapKid, snapAt, last, lastOk, attempts, since, late, done,
                   started, failures, Bad>>

Asked == (1..kid) \cup {Bogus}

Next ==
    \/ Tick
    \/ Rotate
    \/ \E r \in Requests, k \in Asked :
        Answer(r, k) \/ Join(r, k) \/ Lead(r, k) \/ OldStart(r, k)
    \/ \E r \in Requests : OldAcquire(r) \/ Cancel(r)
    \/ \E ok \in BOOLEAN, k \in 1..kid : Finish(ok, k)
    \/ \E k \in 1..kid : LateFinish(k)
    \/ \E noticed \in BOOLEAN : Vanish(noticed)

Spec == Init /\ [][Next]_vars

\* "Unavailable" is said only within a cooldown of a fetch that ended, or while
\* a fetch is overdue.
UnavailableIsBacked == ~badUnavailable
\* A published key id is called unknown only within a cooldown of a fetch that
\* brought a set.
UnknownIsBacked == ~badUnknown
\* At most one fetch starts per cooldown, whatever key ids callers send and
\* whenever they hang up. A fetch that vanished does not count.
OneFetchPerCooldown == ~badBurst
\* A set never replaces one that the provider wrote after it.
NewestSetStays == ~badOlder
=============================================================================
