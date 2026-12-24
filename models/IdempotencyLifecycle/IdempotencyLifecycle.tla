------------------------ MODULE IdempotencyLifecycle ------------------------
\* M-17: the life of an idempotency key, from the client that chooses it to the purge of its receipt.
\* Guards: typescript/packages/api-runtime/src/idempotency.ts
\* Guards: typescript/packages/api-runtime/src/idempotency-turns.ts
\* Guards: rust/crates/baukit-http/src/idempotency
\* Mutant: models/IdempotencyLifecycle/IdempotencyLifecycle.tla: `![k] = IF Has("refusal") THEN "refusal" ELSE "none"]` -> `![k] = "none"]`
\* Mutant: models/IdempotencyLifecycle/IdempotencyLifecycle.tla: `/\ \A i \in 1..Len(sends) : sends[i].key = k => ~sends[i].pending` -> `/\ TRUE`
\* Omits: rust/crates/baukit-http/src/idempotency/postgres.rs::erase_owner_idempotency_receipts (ends the owner, so no client of that owner sends again)
\* Omits: rust/crates/baukit-http/src/idempotency/postgres.rs::with_claim_wait (a claim that gives up answers "in progress", which the client treats like a lost answer)
\* Synced: 14d51a6881332cc33c0424b992951f2a796eff86
(* Tabs of one browser send the same write: same account, operation and body.
   They share the storage that holds the key. A server keeps effect and receipt
   in one transaction, clears the answer after a while and forgets the key much
   later. Answers get lost, requests arrive late, and a rejected request leaves
   no receipt. See README.md for the mapping to the code. *)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Tabs,
    MaxKeys,
    MaxSends,
    MaxIntents, \* writes the user wants per tab, one after the other
    Reloads,    \* TRUE: a tab can lose its memory
    Missing     \* the part of the design that is left out, or "nothing"

ASSUME Missing \in {"nothing", "settle by key", "ended keys", "storage turns",
                    "refusal", "one transaction", "expiry error"}

Has(part) == Missing # part

None == 0
Keys == 1..MaxKeys

VARIABLES
    stored,     \* the key in the shared storage
    minted,     \* number of keys created so far
    old,        \* keys older than the client's ttlMs
    held,       \* tab -> the key in its memory
    loading,    \* tab -> what it read from storage in the turn it holds
    ended,      \* tab -> keys this tab never hands out again
    deleting,   \* tab -> keys it still has to delete from storage
    settled,    \* keys whose end is known and that left the storage
    intent,     \* tab -> number of the write the user wants now
    sends,      \* the requests so far
    receipt,    \* key -> "none", "answer" or "refusal"
    effects,    \* <<tab, intent>> -> how often the write happened
    swallowed   \* a new write got a key that had already ended

vars == <<stored, minted, old, held, loading, ended, deleting, settled,
          intent, sends, receipt, effects, swallowed>>

client == <<stored, minted, held, loading, ended, deleting, settled, intent, swallowed>>
server == <<receipt, effects>>

NotLoading == MaxKeys + 1

Init ==
    /\ stored = None
    /\ minted = 0
    /\ old = {}
    /\ held = [t \in Tabs |-> None]
    /\ loading = [t \in Tabs |-> NotLoading]
    /\ ended = [t \in Tabs |-> {}]
    /\ deleting = [t \in Tabs |-> {}]
    /\ settled = {}
    /\ intent = [t \in Tabs |-> 1]
    /\ sends = <<>>
    /\ receipt = [k \in Keys |-> "none"]
    /\ effects = [w \in Tabs \X (1..MaxIntents) |-> 0]
    /\ swallowed = FALSE

(* The client *)

\* The turn on the slot: no other tab is between its read and its write.
TurnIsFree == Has("storage turns") => \A t \in Tabs : loading[t] = NotLoading

\* trace: not observed (a read of the storage, silent)
Look(t) ==
    /\ intent[t] <= MaxIntents
    /\ held[t] = None \/ (held[t] \in old /\ ~Has("expiry error"))
    /\ loading[t] = NotLoading
    /\ TurnIsFree
    /\ held' = [held EXCEPT ![t] = None]
    /\ loading' = [loading EXCEPT ![t] = stored]
    /\ UNCHANGED <<stored, minted, old, ended, deleting, settled, intent, sends,
                   receipt, effects, swallowed>>

Remembered(t, k) == Has("ended keys") /\ k \in ended[t]

LiveKeyRead(t) ==
    loading[t] \in Keys /\ loading[t] \notin old /\ ~Remembered(t, loading[t])

\* trace: not observed (silent, the next Send names the key)
TakeStored(t) ==
    /\ LiveKeyRead(t)
    /\ held' = [held EXCEPT ![t] = loading[t]]
    /\ loading' = [loading EXCEPT ![t] = NotLoading]
    /\ swallowed' = (swallowed \/ loading[t] \in settled \cup ended[t])
    /\ UNCHANGED <<stored, minted, old, ended, deleting, settled, intent, sends,
                   receipt, effects>>

\* The key ran out and nobody knows what became of its write. The call fails
\* once, so the user decides, and the next call starts a new write. The tab's
\* own key decides before the stored one, which can belong to a later write.
InDoubt(t, k) == Has("expiry error") /\ k \in old /\ k \notin ended[t]

Warned(t) == InDoubt(t, loading[t])

Warn(t) ==
    /\ intent[t] <= MaxIntents
    /\ \E k \in {held[t], loading[t]} :
        /\ InDoubt(t, k)
        /\ ended' = [ended EXCEPT ![t] = @ \cup {k}]
    /\ intent' = [intent EXCEPT ![t] = @ + 1]
    /\ held' = [held EXCEPT ![t] = None]
    /\ loading' = [loading EXCEPT ![t] = NotLoading]
    /\ UNCHANGED <<stored, minted, old, deleting, settled, sends, receipt,
                   effects, swallowed>>

Mint(t) ==
    /\ loading[t] # NotLoading
    /\ ~LiveKeyRead(t)
    /\ ~Warned(t)
    /\ minted < MaxKeys
    /\ minted' = minted + 1
    /\ stored' = minted'
    /\ held' = [held EXCEPT ![t] = minted']
    /\ loading' = [loading EXCEPT ![t] = NotLoading]
    /\ UNCHANGED <<old, ended, deleting, settled, intent, sends, receipt, effects,
                   swallowed>>

Send(t) ==
    /\ intent[t] <= MaxIntents
    /\ held[t] \in Keys \ old
    /\ Len(sends) < MaxSends
    /\ sends' = Append(sends, [tab |-> t, intent |-> intent[t], key |-> held[t],
                               pending |-> TRUE, answer |-> "none", waits |-> TRUE])
    /\ UNCHANGED <<client, old, server>>

\* A timeout, an abort or a lost connection. The request may still arrive.
GiveUp(i) ==
    /\ sends[i].waits
    /\ sends' = [sends EXCEPT ![i].waits = FALSE]
    /\ UNCHANGED <<client, old, server>>

\* The user repeats a write until it succeeds. A key that the server no longer
\* answers for ends the write too, with an error the caller sees.
Hear(i) ==
    LET s == sends[i]
        t == s.tab
        answer == s.answer
        k == s.key
    IN  /\ s.waits
        /\ answer # "none"
        /\ sends' = [sends EXCEPT ![i].waits = FALSE]
        /\ LET drops == answer \in {"ok", "expired"}
           IN  /\ ended' = IF drops THEN [ended EXCEPT ![t] = @ \cup {k}] ELSE ended
               /\ deleting' = IF drops THEN [deleting EXCEPT ![t] = @ \cup {k}] ELSE deleting
               /\ intent' = IF drops /\ intent[t] = s.intent
                                THEN [intent EXCEPT ![t] = @ + 1] ELSE intent
               /\ held' = IF (drops /\ held[t] = k) \/ ~Has("settle by key")
                              THEN [held EXCEPT ![t] = None] ELSE held
               /\ stored' = IF Has("settle by key") THEN stored ELSE None
        /\ UNCHANGED <<minted, old, loading, settled, server, swallowed>>

\* trace: not observed (a deletion in the storage, silent)
Delete(t, k) ==
    /\ k \in deleting[t]
    /\ TurnIsFree
    /\ stored' = IF stored = k THEN None ELSE stored
    /\ deleting' = [deleting EXCEPT ![t] = @ \ {k}]
    /\ settled' = settled \cup {k}
    /\ UNCHANGED <<minted, old, held, loading, ended, intent, server, sends, swallowed>>

Expire(k) ==
    /\ k \in 1..minted
    /\ k \notin old
    /\ old' = old \cup {k}
    /\ UNCHANGED <<client, sends, server>>

\* trace: not observed (the traced tabs keep their memory)
Reload(t) ==
    /\ Reloads
    /\ deleting[t] = {}
    /\ loading[t] = NotLoading
    /\ held[t] # None
    /\ held' = [held EXCEPT ![t] = None]
    /\ ended' = [ended EXCEPT ![t] = {}]
    /\ sends' = [i \in DOMAIN sends |->
                    IF sends[i].tab = t THEN [sends[i] EXCEPT !.waits = FALSE] ELSE sends[i]]
    /\ UNCHANGED <<stored, minted, old, loading, deleting, settled, intent, server, swallowed>>

(* The server *)

Answered(i, answer) ==
    sends' = [sends EXCEPT ![i].pending = FALSE, ![i].answer = answer]

\* The request never arrives.
Lose(i) ==
    /\ sends[i].pending
    /\ Answered(i, "none")
    /\ UNCHANGED <<client, old, server>>

\* An expired session, a quota or a wrong value. The transaction rolls back.
Reject(i) ==
    /\ sends[i].pending
    /\ Answered(i, "rejected")
    /\ UNCHANGED <<client, old, server>>

\* Effect and receipt commit together, or a crash leaves neither.
Commit(i, withReceipt) ==
    LET s == sends[i]
    IN  /\ s.pending
        /\ receipt[s.key] = "none"
        /\ withReceipt \/ ~Has("one transaction")
        /\ effects' = [effects EXCEPT ![<<s.tab, s.intent>>] = @ + 1]
        /\ receipt' = IF withReceipt THEN [receipt EXCEPT ![s.key] = "answer"] ELSE receipt
        /\ Answered(i, IF withReceipt THEN "ok" ELSE "none")
        /\ UNCHANGED <<client, old>>

Replay(i) ==
    /\ sends[i].pending
    /\ receipt[sends[i].key] = "answer"
    /\ Answered(i, "ok")
    /\ UNCHANGED <<client, old, server>>

Refuse(i) ==
    /\ sends[i].pending
    /\ receipt[sends[i].key] = "refusal"
    /\ Answered(i, "expired")
    /\ UNCHANGED <<client, old, server>>

ClearAnswer(k) ==
    /\ receipt[k] = "answer"
    /\ receipt' = [receipt EXCEPT ![k] = IF Has("refusal") THEN "refusal" ELSE "none"]
    /\ UNCHANGED <<client, old, sends, effects>>

\* The refusal outlives ttlMs and the slowest request that carries the key.
\* trace: not observed (the traces end before a key is forgotten)
Forget(k) ==
    /\ receipt[k] = "refusal"
    /\ k \in old
    /\ \A i \in 1..Len(sends) : sends[i].key = k => ~sends[i].pending
    /\ receipt' = [receipt EXCEPT ![k] = "none"]
    /\ UNCHANGED <<client, old, sends, effects>>

Next ==
    \/ \E t \in Tabs :
        \/ Look(t)
        \/ TakeStored(t)
        \/ Warn(t)
        \/ Mint(t)
        \/ Send(t)
        \/ Reload(t)
        \/ \E k \in Keys : Delete(t, k)
    \/ \E i \in 1..Len(sends) :
        \/ GiveUp(i)
        \/ Hear(i)
        \/ Lose(i)
        \/ Reject(i)
        \/ \E withReceipt \in BOOLEAN : Commit(i, withReceipt)
        \/ Replay(i)
        \/ Refuse(i)
    \/ \E k \in Keys :
        \/ Expire(k)
        \/ ClearAnswer(k)
        \/ Forget(k)

Spec == Init /\ [][Next]_vars

\* A finished request that nobody waits for changes nothing any more, and no
\* step depends on the order of the requests. States that differ only in that
\* count as one.
Finished == [tab |-> "", intent |-> 0, key |-> None, pending |-> FALSE,
             answer |-> "none", waits |-> FALSE]

Open(s) == IF s.pending \/ s.waits THEN s ELSE Finished

SendCounts ==
    [s \in {Open(sends[i]) : i \in DOMAIN sends} |->
        Cardinality({i \in DOMAIN sends : Open(sends[i]) = s})]

Relevant == <<client, old, server, SendCounts>>

(* Invariants *)

\* A write whose caller never saw an error for its key happens at most once,
\* however often it is sent.
OneIntentOneEffect == \A w \in DOMAIN effects : effects[w] <= 1

\* No new write gets the key of one that ended, and with it an old answer.
NewIntentNotSwallowed == ~swallowed

Over == old \cup settled \cup UNION {ended[t] : t \in Tabs}

\* Tabs that want the same write at the same time send the same key.
TabsShareTheKey ==
    \A t, u \in Tabs :
        held[t] \in Keys \ Over /\ held[u] \in Keys \ Over => held[t] = held[u]

=============================================================================
