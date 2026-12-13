---- MODULE Reservation ----
EXTENDS Naturals

CONSTANTS Slots, MaxAttempts, Design

VARIABLES attempt, live, packed, held, writes

vars == <<attempt, live, packed, held, writes>>

Init ==
    /\ attempt = 0
    /\ live = FALSE
    /\ packed = FALSE
    /\ held = [s \in Slots |-> 0]
    /\ writes = {}

Reserve(s) ==
    /\ ~packed
    /\ ~live
    /\ held[s] = 0
    /\ attempt < MaxAttempts
    /\ attempt' = attempt + 1
    /\ live' = TRUE
    /\ held' = [held EXCEPT ![s] = attempt + 1]
    /\ UNCHANGED <<packed, writes>>

Expire ==
    /\ live
    /\ live' = FALSE
    /\ UNCHANGED <<attempt, packed, held, writes>>

Confirm(s) ==
    /\ held[s] # 0
    /\ Design = "fixed" => held[s] = attempt
    /\ packed' = TRUE
    /\ writes' = writes \cup {[held |-> held[s], latest |-> attempt]}
    /\ held' = [held EXCEPT ![s] = 0]
    /\ UNCHANGED <<attempt, live>>

Next == Expire \/ \E s \in Slots : Reserve(s) \/ Confirm(s)

Spec == Init /\ [][Next]_vars

ConfirmedByLatestAttempt == \A w \in writes : w.held = w.latest
====
