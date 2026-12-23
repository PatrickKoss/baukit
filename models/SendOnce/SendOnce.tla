------------------------------- MODULE SendOnce -------------------------------
\* M-10: the claim that lets one worker send one kind of notification to one owner on one day.
\* Guards: rust/crates/baukit-push/src/delivery_claim.rs
\* Guards: rust/crates/baukit-push/src/postgres.rs
\* Guards: rust/crates/baukit-push/src/memory.rs
\* Mutant: models/SendOnce/SendOnce.tla: `Design = "current" \/ held = tok[w]` -> `TRUE`
\* Omits: rust/crates/baukit-push/src/postgres.rs::register_device (a registration after the erasure counts as a new account)
\* Synced: ed7e5edab22abeb1d201126169f2731b113b0c8b
(* Several workers evaluate the same owner, date and kind. A worker claims the
   key, sends, and releases the claim only when the provider certainly did not
   take the message, so a later run may try again. A release whose answer got
   lost is sent again. After an accepted message the worker records its ticket.
   The owner's account may be erased at any point of this.
   See README.md for the mapping to baukit-push. *)
EXTENDS Naturals

CONSTANTS
    Workers,
    MaxClaims,  \* bound on won claims
    Design,     \* "current": release deletes whatever claim the key has
    Erasure,    \* "current": a ticket is stored whether or not the owner is erased
    ClaimGuard  \* an owner foreign key or the device check refuses the claim of an erased owner

ASSUME Design \in {"current", "fixed"}
ASSUME Erasure \in {"current", "fixed"}
ASSUME ClaimGuard \in BOOLEAN

VARIABLES
    held,       \* token of the stored claim, 0 when the key is free
    claims,     \* claims won so far; the next token is claims + 1
    pc,         \* worker -> "idle", "claimed", "recording", "releasing"
    tok,        \* worker -> token of its last won claim
    accepted,   \* messages the provider took for this key
    dayOver,    \* the local date has passed in every time zone
    erased,     \* the owner's devices, claims and tickets were deleted
    ticket      \* a pending ticket of the owner is stored

vars == <<held, claims, pc, tok, accepted, dayOver, erased, ticket>>

Init ==
    /\ held = 0
    /\ claims = 0
    /\ pc = [w \in Workers |-> "idle"]
    /\ tok = [w \in Workers |-> 0]
    /\ accepted = 0
    /\ dayOver = FALSE
    /\ erased = FALSE
    /\ ticket = FALSE

\* The insert finds the registered device, under the lock the erasure takes.
MayRecord == Erasure = "current" \/ ~erased

\* INSERT ... ON CONFLICT DO NOTHING. Only the day's own date is evaluated. Without a guard
\* the store cannot tell an erased owner from any other.
ClaimWith(w, guarded) ==
    /\ pc[w] = "idle"
    /\ ~dayOver
    /\ claims < MaxClaims
    /\ IF held = 0 /\ (guarded => ~erased)
       THEN /\ held' = claims + 1
            /\ claims' = claims + 1
            /\ tok' = [tok EXCEPT ![w] = claims + 1]
            /\ pc' = [pc EXCEPT ![w] = "claimed"]
       ELSE UNCHANGED <<held, claims, tok, pc>>
    /\ UNCHANGED <<accepted, dayOver, erased, ticket>>

Claim(w) == ClaimWith(w, ClaimGuard)

\* The provider took the message. The worker cannot tell a lost answer from a
\* lost request, so it keeps the claim in both cases.
SendAccepted(w) ==
    /\ pc[w] = "claimed"
    /\ accepted' = accepted + 1
    /\ pc' = [pc EXCEPT ![w] = "recording"]
    /\ UNCHANGED <<held, claims, tok, dayOver, erased, ticket>>

\* The worker stores the ticket of the accepted message for the later receipt poll.
Record(w) ==
    /\ pc[w] = "recording"
    /\ ticket' = (ticket \/ MayRecord)
    /\ pc' = [pc EXCEPT ![w] = "idle"]
    /\ UNCHANGED <<held, claims, tok, accepted, dayOver, erased>>

\* The provider certainly did not take the message, so the claim goes back.
SendRefused(w) ==
    /\ pc[w] = "claimed"
    /\ pc' = [pc EXCEPT ![w] = "releasing"]
    /\ UNCHANGED <<held, claims, tok, accepted, dayOver, erased, ticket>>

\* DELETE ... WHERE claim_id = token. Without an answer the worker repeats it.
Release(w, answered) ==
    /\ pc[w] = "releasing"
    /\ held' = IF Design = "current" \/ held = tok[w] THEN 0 ELSE held
    /\ pc' = [pc EXCEPT ![w] = IF answered THEN "idle" ELSE "releasing"]
    /\ UNCHANGED <<claims, tok, accepted, dayOver, erased, ticket>>

\* A crashed worker keeps the claim: at most once, never twice.
Crash(w) ==
    /\ pc[w] # "idle"
    /\ pc' = [pc EXCEPT ![w] = "idle"]
    /\ UNCHANGED <<held, claims, tok, accepted, dayOver, erased, ticket>>

EndDay ==
    /\ ~dayOver
    /\ dayOver' = TRUE
    /\ UNCHANGED <<held, claims, pc, tok, accepted, erased, ticket>>

\* The account's erasure deletes the devices, claims and tickets of the owner.
Erase ==
    /\ ~erased
    /\ erased' = TRUE
    /\ held' = 0
    /\ ticket' = FALSE
    /\ UNCHANGED <<claims, pc, tok, accepted, dayOver>>

Purge ==
    /\ dayOver
    /\ held' = 0
    /\ UNCHANGED <<claims, pc, tok, accepted, dayOver, erased, ticket>>

Next ==
    \/ \E w \in Workers :
        \/ Claim(w) \/ SendAccepted(w) \/ Record(w) \/ SendRefused(w) \/ Crash(w)
        \/ \E answered \in BOOLEAN : Release(w, answered)
    \/ EndDay
    \/ Purge
    \/ Erase

Spec == Init /\ [][Next]_vars

(* Invariants *)

\* The owner never gets the same notification twice.
AtMostOnce == accepted <= 1

\* The same without a guard: the erasure frees the key, and a worker that still knows the owner
\* may claim it once more.
AtMostOnceUnlessErased == accepted <= IF erased THEN 2 ELSE 1

\* While the day runs, a worker that may send holds the stored claim, unless the owner was erased.
SenderHoldsClaim ==
    \A w \in Workers : (pc[w] = "claimed" /\ ~dayOver /\ ~erased) => held = tok[w]

\* Whatever a worker still finishes, an erased owner has no ticket.
NoTicketAfterErase == erased => ~ticket

\* With a guard, an erased owner has no claim either.
NoClaimAfterErase == erased => held = 0

=============================================================================
