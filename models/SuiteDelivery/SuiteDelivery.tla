--------------------------- MODULE SuiteDelivery ---------------------------
\* M-21: event deliveries of one link, its failure count and the probes of a disabled link.
\* Guards: rust/crates/baukit-suite/src/domain/probe.rs
\* Guards: rust/crates/baukit-suite/src/services/delivery.rs
\* Guards: rust/crates/baukit-suite/src/adapters/postgres/probe.rs
\* Mutant: models/SuiteDelivery/SuiteDelivery.tla: `"defer" ELSE "refuse"` -> `"refuse" ELSE "refuse"`
\* Mutant: models/SuiteDelivery/SuiteDelivery.tla: `Claimable(at[j]) \/ Design = "unlocked_claim"` -> `Claimable(at[j]) \/ TRUE`
\* Synced: 4b6e3ca50e894cf8194eba0090bdff8ab3a096a0
(* Left out: revoked links, 401 answers, the attempt limit of a job, and the lease. *)
EXTENDS Integers, FiniteSets

CONSTANTS
    Jobs,           \* events that wait for delivery over the link
    MaxTime,
    Threshold,      \* SUITE_CIRCUIT_FAILURES
    ResultWait,     \* SUITE_PROBE_RESULT_WAIT
    FirstDelay,     \* SUITE_FIRST_PROBE_DELAY
    MaxDelay,       \* SUITE_MAX_PROBE_DELAY
    LateResults,    \* a call may outlive ResultWait, for example in a stopped process
    Design

Designs == {"fixed", "own_time_refuses", "deferral_burns_probe", "refuse_during_probe",
            "unlocked_claim", "release_unchecked", "old_failure_overwrites"}
ASSUME Design \in Designs
ASSUME ResultWait < FirstDelay /\ FirstDelay <= MaxDelay

Never == -1

VARIABLES
    clock,
    link,       \* [disabled, failures, due, probes, failedAt]
    pc,         \* per job: waiting, taken, claiming, lost, calling, delivered, refused
    at,         \* per job: the time its attempt began, which every decision uses
    probe,      \* per job: whether its call is a probe
    verdict,    \* what became of the last probe: none, open, failed, deferred
    early       \* a probe was claimed before its time although the last one had failed

vars == <<clock, link, pc, at, probe, verdict, early>>

RECURSIVE Doubled(_, _)
Doubled(delay, times) ==
    IF times = 0 \/ delay >= MaxDelay THEN delay ELSE Doubled(2 * delay, times - 1)
Delay(probes) == LET d == Doubled(FirstDelay, probes) IN IF d > MaxDelay THEN MaxDelay ELSE d

Init ==
    /\ clock = 0
    /\ link = [disabled |-> FALSE, failures |-> 0, due |-> Never, probes |-> 0, failedAt |-> Never]
    /\ pc = [j \in Jobs |-> "waiting"]
    /\ at = [j \in Jobs |-> 0]
    /\ probe = [j \in Jobs |-> FALSE]
    /\ verdict = "none"
    /\ early = FALSE

ClaimedAt == link.due - Delay(link.probes)
ResultOpen == link.disabled /\ link.probes > 0 /\ link.failedAt < ClaimedAt
Due(t) == link.disabled /\ link.due <= t
Abandoned(t) == Design # "deferral_burns_probe" /\ ResultOpen /\ ClaimedAt + ResultWait <= t
Claimable(t) == Due(t) \/ Abandoned(t)

\* A job that may not call waits, or ends for good.
Waits(t) ==
    \/ Design \notin {"deferral_burns_probe", "refuse_during_probe"} /\ ResultOpen
    \/ Design \notin {"deferral_burns_probe", "refuse_during_probe", "own_time_refuses"}
       /\ link.due <= t + ResultWait
Turned(t) == IF Waits(t) THEN "defer" ELSE "refuse"
Turn(j) == pc' = [pc EXCEPT ![j] = IF Turned(at[j]) = "defer" THEN "waiting" ELSE "refused"]

InFlight(j) == pc[j] \in {"taken", "claiming", "lost", "calling"}

Tick(t) ==
    /\ clock < t
    /\ LateResults \/ \A j \in Jobs : InFlight(j) => t < at[j] + ResultWait
    /\ clock' = t
    /\ UNCHANGED <<link, pc, at, probe, verdict, early>>

Take(j) ==
    /\ pc[j] = "waiting"
    /\ pc' = [pc EXCEPT ![j] = "taken"]
    /\ at' = [at EXCEPT ![j] = clock]
    /\ probe' = [probe EXCEPT ![j] = FALSE]
    /\ UNCHANGED <<clock, link, verdict, early>>

\* deliver_claimed reads the link without a lock.
Read(j) ==
    /\ pc[j] = "taken"
    /\ IF ~link.disabled THEN pc' = [pc EXCEPT ![j] = "calling"]
       ELSE IF Claimable(at[j]) THEN pc' = [pc EXCEPT ![j] = "claiming"]
       ELSE Turn(j)
    /\ UNCHANGED <<clock, link, at, probe, verdict, early>>

\* The claim checks again under the row lock.
Claim(j) ==
    /\ pc[j] = "claiming"
    /\ Claimable(at[j]) \/ Design = "unlocked_claim"
    /\ early' = (early \/ (verdict = "failed" /\ link.due > at[j]))
    /\ link' = [link EXCEPT !.probes = @ + 1, !.due = at[j] + Delay(link.probes + 1)]
    /\ pc' = [pc EXCEPT ![j] = "calling"]
    /\ probe' = [probe EXCEPT ![j] = TRUE]
    /\ verdict' = "open"
    /\ UNCHANGED <<clock, at>>

\* trace: not observed (the reload of the link follows in the same call, so ReadAgain logs both)
\* The claim is lost. The job reads the link again and decides with the time it began.
LoseClaim(j) ==
    /\ pc[j] = "claiming"
    /\ ~Claimable(at[j])
    /\ Design # "unlocked_claim"
    /\ pc' = [pc EXCEPT ![j] = "lost"]
    /\ UNCHANGED <<clock, link, at, probe, verdict, early>>

ReadAgain(j) ==
    /\ pc[j] = "lost"
    /\ IF ~link.disabled \/ Claimable(at[j]) THEN pc' = [pc EXCEPT ![j] = "waiting"] ELSE Turn(j)
    /\ UNCHANGED <<clock, link, at, probe, verdict, early>>

IsLastProbe(j) == probe[j] /\ verdict = "open" /\ ClaimedAt = at[j]

Deliver(j) ==
    /\ pc[j] = "calling"
    /\ link' = [link EXCEPT !.disabled = FALSE, !.failures = 0, !.due = Never, !.probes = 0]
    /\ pc' = [pc EXCEPT ![j] = "delivered"]
    /\ verdict' = "none"
    /\ UNCHANGED <<clock, at, probe, early>>

Fail(j) ==
    /\ pc[j] = "calling"
    /\ LET failed == [link EXCEPT !.failedAt =
                          IF Design = "old_failure_overwrites" \/ at[j] > @ THEN at[j] ELSE @]
           disables == ~link.disabled /\ link.failures + 1 >= Threshold
       IN
       /\ link' = CASE link.disabled -> failed
                    [] disables ->
                         [failed EXCEPT !.disabled = TRUE, !.failures = Threshold,
                                        !.due = at[j] + Delay(0), !.probes = 0]
                    [] OTHER -> [failed EXCEPT !.failures = @ + 1]
       /\ verdict' = IF disables \/ IsLastProbe(j) THEN "failed" ELSE verdict
    /\ pc' = [pc EXCEPT ![j] = "waiting"]
    /\ UNCHANGED <<clock, at, probe, early>>

ClaimIsMine(s) == link.disabled /\ link.probes > 0 /\ link.due = s + Delay(link.probes)
Release(s) == IF ClaimIsMine(s) THEN [link EXCEPT !.due = s, !.probes = @ - 1] ELSE link

\* The breaker on this side is open, so the call never reached the peer.
Defer(j) ==
    /\ pc[j] = "calling"
    /\ link' = CASE ~probe[j] \/ Design = "deferral_burns_probe" -> link
                 [] Design = "release_unchecked" /\ link.disabled /\ link.probes > 0 ->
                        [link EXCEPT !.due = at[j], !.probes = @ - 1]
                 [] OTHER -> Release(at[j])
    /\ verdict' = IF IsLastProbe(j) THEN "deferred" ELSE verdict
    /\ pc' = [pc EXCEPT ![j] = "waiting"]
    /\ UNCHANGED <<clock, at, probe, early>>

\* The process stops, or it cannot store the result. The job runs again.
Crash(j) ==
    /\ InFlight(j)
    /\ pc' = [pc EXCEPT ![j] = "waiting"]
    /\ UNCHANGED <<clock, link, at, probe, verdict, early>>

Next ==
    \/ \E t \in 1..MaxTime : Tick(t)
    \/ \E j \in Jobs :
        \/ Take(j)
        \/ Read(j)
        \/ Claim(j)
        \/ LoseClaim(j)
        \/ ReadAgain(j)
        \/ Deliver(j)
        \/ Fail(j)
        \/ Defer(j)
        \/ Crash(j)

Spec == Init /\ [][Next]_vars

\* An event is given up only when the last call that should have reached the peer failed.
RefusedAfterFailure ==
    [][\A j \in Jobs : pc[j] # "refused" /\ pc'[j] = "refused" => verdict = "failed"]_vars

\* The part of RefusedAfterFailure for a job that began when the first probe was already due.
DueJobWaits ==
    [][\A j \in Jobs :
        /\ pc[j] # "refused" /\ pc'[j] = "refused"
        /\ verdict = "deferred" /\ link.probes = 0
        => at[j] < link.failedAt + FirstDelay]_vars

OneProbeAtATime ==
    Cardinality({j \in Jobs : pc[j] = "calling" /\ probe[j] /\ clock < at[j] + ResultWait}) <= 1

\* After a failed probe the next one waits until it is due.
ProbesStayRare == ~early
=============================================================================
