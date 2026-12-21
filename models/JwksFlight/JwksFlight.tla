----------------------------- MODULE JwksFlight -----------------------------
\* M-14: the single-flight JWKS cache of one process, whose callers can go away.
\* Guards: rust/crates/baukit-auth/src/verifier/jwks.rs
\* Mutant: models/JwksFlight/JwksFlight.tla: `t >= last + Cooldown` -> `t > last`
\* Synced: c2fe2d60c
(* Requests verify tokens against one cached key set. A request that finds no
   usable set, or not its key, joins the running fetch or starts one. The HTTP
   server drops a request on a client disconnect or a route timeout. A fetch
   that fails, times out, panics or loses its runtime is a failed Finish. See
   README.md for the mapping to baukit-auth. *)
EXTENDS Naturals

CONSTANTS
    Requests,
    Fresh,        \* ttl in ticks
    Usable,       \* ttl plus stale grace in ticks
    Cooldown,     \* refresh cooldown in ticks
    MaxTime,
    MaxKid,       \* the provider publishes keys 1..MaxKid, one after the other
    MaxFailures,  \* fetches that may fail
    Design        \* "current": the caller owns the fetch and stamps the cooldown
                  \* before it. "detached": only moves the fetch to its own task.
                  \* "late_stamp": only stamps the cooldown when the fetch ends.
                  \* "fixed": both, and a miss joins a running fetch before it
                  \* looks at the cooldown.

ASSUME Design \in {"current", "detached", "late_stamp", "fixed"}
Joins == Design = "fixed"
LateStamp == Design \in {"late_stamp", "fixed"}
Detaches == Design \in {"detached", "fixed"}

Never == MaxTime + Cooldown + 1    \* no such time yet
Free == "free"
Detached == "detached"
Bogus == MaxKid + 1                \* a key id the provider never publishes

VARIABLES
    now, kid,            \* the clock and the newest published key
    snapKid, snapAt,     \* the stored set holds keys 1..snapKid (0: no set)
    last,                \* last_attempt
    attempts,            \* finished fetches, only before the fix
    flight,              \* who waits as leader for the running fetch
    pc, rKid, rMode,     \* per request
    rNow, rAtt,          \* time and attempts a request started with, only before the fix
    done, started,       \* ghosts: when the last fetch ended and started
    failures,
    badUnavailable, badUnknown, badBurst

vars == <<now, kid, snapKid, snapAt, last, attempts, flight, pc, rKid, rMode, rNow,
          rAtt, done, started, failures, badUnavailable, badUnknown, badBurst>>
Req == <<pc, rKid, rMode, rNow, rAtt>>
Bad == <<badUnavailable, badUnknown, badBurst>>
Cache == <<snapKid, snapAt, last, attempts, flight, done, started, failures>>

Init ==
    /\ now = 0 /\ kid = 1 /\ snapKid = 0 /\ snapAt = 0 /\ last = Never
    /\ attempts = 0 /\ flight = Free
    /\ pc = [r \in Requests |-> "idle"]
    /\ rKid = [r \in Requests |-> 0] /\ rMode = [r \in Requests |-> "none"]
    /\ rNow = [r \in Requests |-> 0] /\ rAtt = [r \in Requests |-> 0]
    /\ done = Never /\ started = Never /\ failures = 0
    /\ badUnavailable = FALSE /\ badUnknown = FALSE /\ badBurst = FALSE

UsableAt(t) == snapKid # 0 /\ t < snapAt + Usable
Allowed(t) == last = Never \/ t >= last + Cooldown
\* A refusal needs a fetch that ended less than a cooldown before the request.
\* "unknown" is always right for a key id the provider never publishes.
Backed(t) == done # Never /\ t < done + Cooldown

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
    /\ badUnavailable' = (badUnavailable \/ (answer = "unavailable" /\ ~Backed(t)))
    /\ badUnknown' = (badUnknown \/ (answer = "unknown" /\ k # Bogus /\ ~Backed(t)))
    /\ UNCHANGED badBurst

StartFetch(r) ==
    /\ flight' = r /\ started' = now
    /\ badBurst' = (badBurst \/ (started # Never /\ now < started + Cooldown))
    /\ UNCHANGED <<snapKid, snapAt, attempts, done, failures, badUnavailable, badUnknown>>

------------------------------------------------------------------------------
\* The fixed design: `look_up` decides under one lock.

AnswerNow(k) ==
    CASE Mode(k) \in {"fresh", "stale"} -> "key"
      [] Mode(k) = "unknown" -> "unknown"
      [] Mode(k) = "required" -> "unavailable"

\* No wait: the key is known, or the cooldown runs and no fetch does.
Answer(r, k) ==
    /\ Joins /\ pc[r] = "idle"
    /\ \/ Mode(k) = "fresh"
       \/ Mode(k) = "stale" /\ flight # Free
       \/ flight = Free /\ ~Allowed(now)
    /\ Refuse(now, k, AnswerNow(k))
    /\ UNCHANGED <<now, kid, Cache, Req>>

Join(r, k) ==
    /\ Joins /\ pc[r] = "idle" /\ flight # Free
    /\ Mode(k) \in {"unknown", "required"}
    /\ pc' = [pc EXCEPT ![r] = "wait"]
    /\ rKid' = [rKid EXCEPT ![r] = k] /\ rMode' = [rMode EXCEPT ![r] = Mode(k)]
    /\ UNCHANGED <<now, kid, Cache, rNow, rAtt, Bad>>

Lead(r, k) ==
    /\ Joins /\ pc[r] = "idle" /\ flight = Free /\ Allowed(now)
    /\ Mode(k) # "fresh"
    /\ pc' = [pc EXCEPT ![r] = "fetch"]
    /\ rKid' = [rKid EXCEPT ![r] = k] /\ rMode' = [rMode EXCEPT ![r] = Mode(k)]
    /\ StartFetch(r)
    /\ UNCHANGED <<now, kid, last, rNow, rAtt>>

\* What a request that waits for the running fetch hears when it ends.
Hears(r, ok) ==
    IF ok THEN (IF rKid[r] <= kid THEN "key" ELSE "unknown")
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
               /\ UNCHANGED <<now, kid, rKid, rMode, rNow, rAtt>>

------------------------------------------------------------------------------
\* The fetch ends and answers its leader, and everyone who joined it.
Finish(ok) ==
    /\ flight # Free
    /\ ok \/ failures < MaxFailures
    /\ failures' = IF ok THEN failures ELSE failures + 1
    /\ attempts' = IF Joins THEN attempts ELSE attempts + 1
    /\ done' = now
    /\ last' = IF LateStamp THEN now ELSE last
    /\ snapKid' = IF ok THEN kid ELSE snapKid
    /\ snapAt' = IF ok THEN now ELSE snapAt
    /\ flight' = Free
    /\ IF Joins
       THEN /\ pc' = [r \in Requests |-> "idle"]
            /\ rKid' = [r \in Requests |-> 0] /\ rMode' = [r \in Requests |-> "none"]
            /\ UNCHANGED <<rNow, rAtt>>
       ELSE IF flight \in Requests THEN Reset(flight) ELSE UNCHANGED Req
    /\ UNCHANGED <<now, kid, started, Bad>>

\* The server drops the request. A fetch it owns stops with it.
Cancel(r) ==
    /\ pc[r] \in {"wait", "fetch"}
    /\ Reset(r)
    /\ flight' = IF pc[r] = "wait" THEN flight ELSE IF Detaches THEN Detached ELSE Free
    /\ UNCHANGED <<now, kid, snapKid, snapAt, last, attempts, done, started, failures, Bad>>

Asked == (1..kid) \cup {Bogus}

Next ==
    \/ Tick
    \/ Rotate
    \/ \E r \in Requests, k \in Asked :
        Answer(r, k) \/ Join(r, k) \/ Lead(r, k) \/ OldStart(r, k)
    \/ \E r \in Requests : OldAcquire(r) \/ Cancel(r)
    \/ \E ok \in BOOLEAN : Finish(ok)

Spec == Init /\ [][Next]_vars

\* "Unavailable" is said only within a cooldown of a fetch that ended.
UnavailableIsBacked == ~badUnavailable
\* A published key id is called unknown only within a cooldown of a fetch that ended.
UnknownIsBacked == ~badUnknown
\* At most one fetch starts per cooldown, whatever key ids callers send and
\* whenever they hang up.
OneFetchPerCooldown == ~badBurst
=============================================================================
