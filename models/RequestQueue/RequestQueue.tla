---------------------------- MODULE RequestQueue ----------------------------
\* M-27: one stored request, from the tab that stores it to the answer of the server.
\* Guards: typescript/packages/sync-client/src/requests/list.ts
\* Guards: typescript/packages/sync-client/src/requests/run.ts
\* Guards: typescript/packages/sync-client/src/requests/turn.ts
\* Guards: typescript/packages/sync-client/src/requests/deliver.ts
\* Mutant: models/RequestQueue/RequestQueue.tla: `doing[t] = "nothing" /\ (turn = t \/ ~Has("turns"))` -> `doing[t] = "nothing"`
\* Synced: e44c5699da9dba55c473c32aae7148f913c1b80d
(* Two tabs share one stored request. A tab sends it only during its turn, marks
   it before it sends, and can end at any moment. Requests arrive late or never.
   The server keeps effect and receipt in one transaction and forgets the
   receipt much later. See README.md for the mapping to the code. *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Tabs,
    MaxKeys,
    MaxSends,
    Missing     \* the part of the design that is left out, or "nothing"

ASSUME Missing \in {"nothing", "turns", "mark before send", "question after refusal",
                    "question before new key", "question after expired"}

Has(part) == Missing # part

Nobody == "nobody"
Keys == 1..MaxKeys

VARIABLES
    state,      \* "waiting", "uncertain", "unknown", "refused", "withdrawn" or "done"
    cause,      \* why an unknown request has to be asked for: "refused" or "late"
    key,        \* the stored key, equal to the number of keys so far
    turn,       \* the tab that holds the lock, or Nobody
    doing,      \* tab -> "nothing", "first" or "repeat": the send whose answer it waits for
    sent,       \* tab -> the number of that send
    sends,      \* number of sends so far
    carries,    \* send -> its key
    pending,    \* sends that may still arrive
    answer,     \* send -> "none", "ok", "refused" or "expired"
    old,        \* keys older than repeatForMs
    receipts,   \* keys whose receipt the server holds
    effects     \* how often the request happened

vars == <<state, cause, key, turn, doing, sent, sends, carries, pending, answer,
          old, receipts, effects>>

network == <<sends, carries, pending, answer>>
server == <<receipts, effects>>

Init ==
    /\ state = "waiting"
    /\ cause = "late"
    /\ key = 1
    /\ turn = Nobody
    /\ doing = [t \in Tabs |-> "nothing"]
    /\ sent = [t \in Tabs |-> 0]
    /\ sends = 0
    /\ carries = [i \in 1..MaxSends |-> 0]
    /\ pending = {}
    /\ answer = [i \in 1..MaxSends |-> "none"]
    /\ old = {}
    /\ receipts = {}
    /\ effects = 0

(* The device *)

TakeTurn(t) ==
    /\ turn = Nobody
    /\ turn' = t
    /\ UNCHANGED <<state, cause, key, doing, sent, network, old, server>>

MayWork(t) == doing[t] = "nothing" /\ (turn = t \/ ~Has("turns"))

\* A run ends, or its tab closes or crashes. What it sent can still arrive.
EndRun(t) ==
    /\ turn = t \/ doing[t] # "nothing"
    /\ turn' = IF turn = t THEN Nobody ELSE turn
    /\ doing' = [doing EXCEPT ![t] = "nothing"]
    /\ UNCHANGED <<state, cause, key, sent, network, old, server>>

\* The mark and the send are two steps of the code. A crash between them is
\* a send that never arrives.
Send(t) ==
    /\ MayWork(t)
    /\ state = "waiting" \/ (state = "uncertain" /\ key \notin old)
    /\ sends < MaxSends
    /\ sends' = sends + 1
    /\ carries' = [carries EXCEPT ![sends'] = key]
    /\ pending' = pending \cup {sends'}
    /\ sent' = [sent EXCEPT ![t] = sends']
    /\ doing' = [doing EXCEPT ![t] = IF state = "waiting" THEN "first" ELSE "repeat"]
    /\ state' = IF Has("mark before send") THEN "uncertain" ELSE state
    /\ UNCHANGED <<cause, key, turn, answer, old, server>>

\* The error proves that a first send never left the device.
NeverLeft(t) ==
    /\ doing[t] = "first"
    /\ sent[t] \in pending
    /\ pending' = pending \ {sent[t]}
    /\ state' = IF state = "uncertain" /\ carries[sent[t]] = key THEN "waiting" ELSE state
    /\ doing' = [doing EXCEPT ![t] = "nothing"]
    /\ UNCHANGED <<cause, key, turn, sent, sends, carries, answer, old, server>>

StillStored(t) == state \notin {"withdrawn", "done"} /\ carries[sent[t]] = key

\* No answer needs no step of its own: EndRun covers it.
HearOk(t) ==
    /\ doing[t] # "nothing"
    /\ answer[sent[t]] = "ok"
    /\ state' = IF StillStored(t) THEN "done" ELSE state
    /\ doing' = [doing EXCEPT ![t] = "nothing"]
    /\ UNCHANGED <<cause, key, turn, sent, network, old, server>>

HearRefusal(t) ==
    /\ doing[t] # "nothing"
    /\ answer[sent[t]] = "refused"
    /\ doing' = [doing EXCEPT ![t] = "nothing"]
    /\ LET next == IF doing[t] = "first" \/ ~Has("question after refusal")
                       THEN "refused" ELSE "unknown"
       IN  /\ state' = IF StillStored(t) THEN next ELSE state
           /\ cause' = IF StillStored(t) THEN "refused" ELSE cause
    /\ UNCHANGED <<key, turn, sent, network, old, server>>

HearExpired(t) ==
    /\ doing[t] # "nothing"
    /\ answer[sent[t]] = "expired"
    /\ doing' = [doing EXCEPT ![t] = "nothing"]
    /\ LET next == IF Has("question after expired") THEN "unknown" ELSE "refused"
           why == IF Has("question after expired") THEN "late" ELSE "refused"
       IN  /\ state' = IF StillStored(t) THEN next ELSE state
           /\ cause' = IF StillStored(t) THEN why ELSE cause
    /\ UNCHANGED <<key, turn, sent, network, old, server>>

NeedsQuestion == state = "unknown" \/ (state = "uncertain" /\ key \in old)

\* The app says "unknown" while an earlier send can still arrive. Then nothing
\* changes but the state, which leads to the same question again.
IsApplied ==
    IF effects > 0 THEN "applied"
    ELSE IF pending = {} \/ ~Has("question before new key") THEN "not-applied"
    ELSE "unknown"

Ask(t) ==
    /\ MayWork(t)
    /\ NeedsQuestion
    /\ LET why == IF state = "unknown" THEN cause ELSE "late"
           said == IsApplied
       IN  /\ cause' = why
           /\ \/ said = "applied" /\ state' = "done" /\ UNCHANGED key
              \/ said = "unknown" /\ state' = "unknown" /\ UNCHANGED key
              \/ said = "not-applied" /\ why = "refused" /\ state' = "refused" /\ UNCHANGED key
              \/ said = "not-applied" /\ why = "late" /\ key < MaxKeys
                 /\ state' = "waiting" /\ key' = key + 1
    /\ UNCHANGED <<turn, doing, sent, network, old, server>>

\* The user takes the request back, in any tab and at any time.
Withdraw ==
    /\ state = "waiting"
    /\ state' = "withdrawn"
    /\ UNCHANGED <<cause, key, turn, doing, sent, network, old, server>>

\* The time of a key counts from its first send.
Expire ==
    /\ key \notin old
    /\ state # "waiting"
    /\ old' = old \cup {key}
    /\ UNCHANGED <<state, cause, key, turn, doing, sent, network, server>>

(* The server *)

Arrive(i) == i \in pending /\ pending' = pending \ {i}

Commit(i) ==
    /\ Arrive(i)
    /\ answer' = [answer EXCEPT ![i] = "ok"]
    /\ receipts' = receipts \cup {carries[i]}
    /\ effects' = IF carries[i] \in receipts THEN effects ELSE effects + 1
    /\ UNCHANGED <<state, cause, key, turn, doing, sent, sends, carries, old>>

\* A 4xx. It leaves no receipt, and a repeat of a committed key never gets one.
Refuse(i) ==
    /\ Arrive(i)
    /\ carries[i] \notin receipts
    /\ answer' = [answer EXCEPT ![i] = "refused"]
    /\ UNCHANGED <<state, cause, key, turn, doing, sent, sends, carries, old, server>>

\* A 409 for an expired receipt. The server knows the key and no longer has the answer.
SayExpired(i) ==
    /\ Arrive(i)
    /\ carries[i] \in receipts
    /\ answer' = [answer EXCEPT ![i] = "expired"]
    /\ UNCHANGED <<state, cause, key, turn, doing, sent, sends, carries, old, server>>

Lose(i) ==
    /\ Arrive(i)
    /\ UNCHANGED <<state, cause, key, turn, doing, sent, sends, carries, answer, old, server>>

\* The receipt outlives repeatForMs and the slowest request with the key.
Forget(k) ==
    /\ k \in receipts \cap old
    /\ \A i \in pending : carries[i] # k
    /\ receipts' = receipts \ {k}
    /\ UNCHANGED <<state, cause, key, turn, doing, sent, network, old, effects>>

Next ==
    \/ \E t \in Tabs :
        \/ TakeTurn(t)
        \/ EndRun(t)
        \/ Send(t)
        \/ NeverLeft(t)
        \/ HearOk(t)
        \/ HearRefusal(t)
        \/ HearExpired(t)
        \/ Ask(t)
    \/ Withdraw
    \/ Expire
    \/ \E i \in 1..MaxSends : Commit(i) \/ Refuse(i) \/ SayExpired(i) \/ Lose(i)
    \/ \E k \in Keys : Forget(k)

Spec == Init /\ [][Next]_vars

(* Invariants *)

AtMostOneEffect == effects <= 1

\* The list says "never happened" only when it did not and never will.
Final == {"refused", "withdrawn"}
RefusedHasNoEffect == state = "refused" => effects = 0
WithdrawnHasNoEffect == state = "withdrawn" => effects = 0
FinalIsOver == state \in Final => pending = {}

\* A request leaves the list as done only after its effect.
DoneHasEffect == state = "done" => effects = 1

=============================================================================
