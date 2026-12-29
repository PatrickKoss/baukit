------------------------- MODULE ClientAccountSwitch -------------------------
\* M-07: account switching and erasure on one device.
\* Guards: typescript/packages/data-contracts
\* Guards: typescript/packages/auth-native
\* Guards: typescript/packages/api-runtime
\* Guards: typescript/packages/purchases-core
\* Mutant: models/ClientAccountSwitch/ClientAccountSwitch.tla: `IF Design = "fixed" THEN s ELSE lastSel` -> `IF Design = "fixed" THEN lastSel ELSE lastSel`
\* Mutant: models/ClientAccountSwitch/ClientAccountSwitch.tla: `Design = "fixed" => i = 1 /\ Allowed` -> `Design = "fixed" => Allowed` with ClientAccountSwitch_store_fixed
\* Mutant: models/ClientAccountSwitch/ClientAccountSwitch.tla: `Another(r) == BindRequests /\ Told(r)` -> `Another(r) == FALSE` with ClientAccountSwitch_request_fixed
\* Mutant: models/ClientAccountSwitch/ClientAccountSwitch.tla: `ELSE t = req[r].carries` -> `ELSE TRUE` with ClientAccountSwitch_request_fixed
\* Mutant: models/ClientAccountSwitch/ClientAccountSwitch.tla: `AskTokens(r) == BindRequests /\ req[r].replayed` -> `AskTokens(r) == BindRequests /\ req[r].replayed /\ Unknown(r)` with ClientAccountSwitch_request_fixed
\* Mutant: models/ClientAccountSwitch/ClientAccountSwitch.tla: `TokensDecide /\ token \in {None, req[r].carries}` -> `TokensDecide /\ token \in {None}` with ClientAccountSwitch_request_fixed
\* Mutant: models/ClientAccountSwitch/ClientAccountSwitch.tla: `[erasedMark EXCEPT ![active] = "asked"]` -> `[erasedMark EXCEPT ![active] = "confirmed"]`
\* Mutant: models/ClientAccountSwitch/ClientAccountSwitch.tla: `Design = "fixed" /\ erasedMark[token] = "confirmed"` -> `Design = "fixed" /\ FALSE`
\* Omits: typescript/packages/data-contracts/src/partition-registry.ts::unansweredErasures (a person deletes a partition whose erasure got no answer, and no step does it alone)
\* Omits: typescript/packages/data-contracts/src/partition-erasures.ts::eraseUnselected (deletes the closed partition of an erased profile while another one is open, and the model keeps it closed)
\* Omits: typescript/packages/api-runtime/src/fetch.ts::runAccountHook (calls `onProfileErased`, `onOtherProfileErased` or `onUnauthorizedExhausted` after a refusal, account-hooks.test.ts covers it)
\* Omits: typescript/packages/data-contracts/src/scoped-lifecycle.ts::handleAccountErased (ErasedPartitionOwner models how it finds the partition)
\* Synced: 74ad57f0c56135ff4f68659443a7cfd297527256
(* One device, several tabs sharing a session token, a lifecycle in the tab
   under test, per-subject partitions with an outbox, and server-side erasure.
   Next to it the services that follow the signed-in account: the store user,
   the push registration and the analytics identity. And the API requests that
   a screen starts for an account and api-runtime repeats after a 401 or a 503.
   See README.md for the mapping to the TypeScript packages. *)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Subjects,
    MaxGen,      \* bound on session generations (sign-ins and sign-outs)
    Services,    \* the services checked: "store", "push", "analytics"
    MaxCalls,    \* bound on open starts and calls of one service
    Design,      \* "current" or "fixed"
    Requests,    \* the API requests checked
    BindRequests, \* api-runtime compares sessionSubject before every token use
    TokensDecide  \* after a 401 matching tokens win over an unset subject

ASSUME Design \in {"current", "fixed"}
ASSUME Services \subseteq {"store", "push", "analytics"}
ASSUME BindRequests \in BOOLEAN /\ TokensDecide \in BOOLEAN

None == "none"
NoReq == [subj |-> None, gen |-> 0]
Idle == [owner |-> None, seen |-> None, phase |-> "idle", carries |-> None,
         retried |-> FALSE, replayed |-> FALSE, asked |-> 0]

VARIABLES
    token,        \* the shared session: subject or None (other tabs replace it)
    gen,          \* session generation, bumped on every sign-in and sign-out
    active,       \* tab 1 lifecycle: subject of the ready partition, or None
    lastSel,      \* tab 1 lifecycle: lastSelectedPartition
    pending,      \* a session change broadcast tab 1 has not applied yet
    partition,    \* subject -> local partition exists
    outbox,       \* subject -> partition has unsynced changes
    serverErased, \* subject -> erased on the server
    erasedMark,   \* subject -> durable mark: None, "asked" or "confirmed" (fixed design only)
    erasingMem,   \* in-memory erased flag of erasure.ts (lost on reload), or None
    erasedByMe,   \* subject -> this device erased it on the server
    inflight,     \* tab 1 request in flight: [subj, gen] stamped at send, or NoReq
    adopt,        \* tab 1 adopt: NoReq, or [subj, gen] after the subject recheck
    badPush,      \* a push from partition p carried another subject's token
    badErase,     \* a profile_erased signal deleted a partition of a live subject
    pushAfterErase, \* a push for s after this device erased s on the server
    badDelete,    \* the server erased another profile than the one this tab erases
    owner,        \* service -> the login [subj, gen] that started it last, or NoReq
    user,         \* service -> subject the service acts for, or None
    starting,     \* service -> logins whose start still waits (see Prepare)
    calls,        \* service -> calls in request order: [op, subj, gen, sent]
    started,      \* service -> logins that started it
    orphan,       \* service -> an unregister could not remove the user
    badCall,      \* a call of one account carried another account's token
    badSignOut,   \* the sign-out of one account ended another account's session
    shown,        \* the subject the app gives api-runtime: token, None, or a stale one
    req,          \* request -> [owner, seen, phase, carries, ...], see BeginRequest
    badRequest    \* a request went out with another account's token

Following == <<owner, user, starting, calls, started, orphan, badCall>>
Asked == <<shown, req, badRequest>>
Device == <<token, gen, active, lastSel, pending, partition, outbox, serverErased,
            erasedMark, erasingMem, erasedByMe, inflight, adopt, badPush, badErase,
            pushAfterErase, badDelete, badSignOut>>
local == <<Device, Asked>>

vars == <<token, gen, active, lastSel, pending, partition, outbox, serverErased,
          erasedMark, erasingMem, erasedByMe, inflight, adopt, badPush, badErase,
          pushAfterErase, badDelete, owner, user, starting, calls, started,
          orphan, badCall, badSignOut, shown, req, badRequest>>

Init ==
    /\ token = None /\ gen = 0
    /\ active = None /\ lastSel = None /\ pending = FALSE
    /\ partition = [s \in Subjects |-> FALSE]
    /\ outbox = [s \in Subjects |-> FALSE]
    /\ serverErased = [s \in Subjects |-> FALSE]
    /\ erasedMark = [s \in Subjects |-> None]
    /\ erasingMem = None
    /\ erasedByMe = [s \in Subjects |-> FALSE]
    /\ inflight = NoReq /\ adopt = NoReq
    /\ badPush = FALSE /\ badErase = FALSE /\ pushAfterErase = FALSE
    /\ badDelete = FALSE
    /\ owner = [v \in Services |-> NoReq]
    /\ user = [v \in Services |-> None]
    /\ starting = [v \in Services |-> {}]
    /\ calls = [v \in Services |-> <<>>]
    /\ started = [v \in Services |-> {}]
    /\ orphan = [v \in Services |-> FALSE]
    /\ badCall = FALSE /\ badSignOut = FALSE
    /\ shown = None /\ req = [r \in Requests |-> Idle] /\ badRequest = FALSE

Flags == <<badPush, badErase, pushAfterErase, badDelete, badSignOut>>
Erasure == <<erasingMem, erasedByMe>>

\* Sign-in or sign-out in any tab: the token changes now, the broadcast reaches
\* tab 1 later. clearSession in the template broadcasts the same way.
SignIn(s) ==
    /\ gen < MaxGen
    /\ token # s
    /\ ~serverErased[s]
    /\ token' = s /\ gen' = gen + 1 /\ pending' = TRUE
    /\ UNCHANGED <<active, lastSel, partition, outbox, serverErased, erasedMark,
                   Erasure, inflight, adopt, Flags>>

SignOut ==
    /\ gen < MaxGen
    /\ token # None
    /\ token' = None /\ gen' = gen + 1 /\ pending' = TRUE
    /\ UNCHANGED <<active, lastSel, partition, outbox, serverErased, erasedMark,
                   Erasure, inflight, adopt, Flags>>

\* Tab 1 applies the broadcast: selectSubject(token) or clear(). A selected
\* subject's partition is opened (created if missing). The fixed design
\* refuses to open a partition whose erasure the server confirmed.
Deliver ==
    /\ pending
    /\ pending' = FALSE
    /\ IF token = None
       THEN active' = None /\ UNCHANGED <<lastSel, partition>>
       ELSE IF Design = "fixed" /\ erasedMark[token] = "confirmed"
       THEN active' = None /\ UNCHANGED <<lastSel, partition>>
       ELSE /\ active' = token
            /\ lastSel' = token
            /\ partition' = [partition EXCEPT ![token] = TRUE]
    /\ UNCHANGED <<token, gen, outbox, serverErased, erasedMark, Erasure, inflight,
                   adopt, Flags>>

\* Local edit in the ready partition.
\* trace: not observed (the lifecycle test writes no outbox entries)
Edit ==
    /\ active # None
    /\ outbox' = [outbox EXCEPT ![active] = TRUE]
    /\ UNCHANGED <<token, gen, active, lastSel, pending, partition, serverErased,
                   erasedMark, Erasure, inflight, adopt, Flags>>

\* api-runtime sends a request with the token current at send time.
\* trace: not observed (api-runtime is outside the lifecycle test; SilentRequest takes it before a Respond line)
Request ==
    /\ inflight = NoReq /\ token # None
    /\ inflight' = [subj |-> token, gen |-> gen]
    /\ UNCHANGED <<token, gen, active, lastSel, pending, partition, outbox,
                   serverErased, erasedMark, Erasure, adopt, Flags>>

\* The server erases s (another device, or the data-subject API).
\* trace: not observed (the server side is outside the lifecycle test; SilentRequest takes it before a Respond line)
EraseServerElsewhere(s) ==
    /\ ~serverErased[s]
    /\ serverErased' = [serverErased EXCEPT ![s] = TRUE]
    /\ UNCHANGED <<token, gen, active, lastSel, pending, partition, outbox,
                   erasedMark, Erasure, inflight, adopt, Flags>>

LocalErase(s) ==
    /\ partition' = [partition EXCEPT ![s] = FALSE]
    /\ outbox' = [outbox EXCEPT ![s] = FALSE]
    /\ badErase' = (badErase \/ ~serverErased[s])

\* The response arrives. For an erased subject it is 401 profile_erased and
\* api-runtime fires onProfileErased; the template calls handleProfileErased
\* and clearSession.
\* Current: no subject, no session check; erases lastSelectedPartition.
\* Fixed: dropped if another account is signed in; erases only its subject. A
\* new sign-in of the same account does not count, because the runtime compares
\* the accounts and not the sessions.
Respond ==
    /\ inflight # NoReq
    /\ inflight' = NoReq
    /\ LET s == inflight.subj
           stale == token \notin {None, s}
       IN IF ~serverErased[s] \/ (Design = "fixed" /\ stale)
          THEN UNCHANGED <<token, gen, active, pending, partition, outbox, badErase>>
          ELSE LET victim == IF Design = "fixed" THEN s ELSE lastSel IN
               /\ IF victim = None
                  THEN UNCHANGED <<partition, outbox, badErase>>
                  ELSE LocalErase(victim)
               /\ active' = None
               /\ token' = None
               /\ gen' = IF gen < MaxGen THEN gen + 1 ELSE gen
               /\ pending' = FALSE
    /\ UNCHANGED <<lastSel, serverErased, erasedMark, Erasure, adopt, badPush,
                   pushAfterErase, badDelete, badSignOut>>

\* recheckServerSubjectBeforeSyncAdoption: the server confirms the token's
\* subject equals the active partition's subject.
\* trace: not observed (the lifecycle test does not run sync adoption)
Recheck ==
    /\ adopt = NoReq
    /\ erasingMem = None
    /\ active # None /\ outbox[active]
    /\ token = active
    /\ adopt' = [subj |-> active, gen |-> gen]
    /\ UNCHANGED <<token, gen, active, lastSel, pending, partition, outbox,
                   serverErased, erasedMark, Erasure, inflight, Flags>>

\* adopt() pushes the partition's outbox, reading the token at send time.
\* Fixed: the token provider refuses a token from another generation, so a
\* switch between recheck and push aborts the adopt. The server refuses a push
\* for a profile it erased.
\* trace: not observed (the lifecycle test does not run sync adoption)
Push ==
    /\ adopt # NoReq
    /\ adopt' = NoReq
    /\ LET p == adopt.subj IN
       IF token = None \/ ~partition[p]
          \/ (Design = "fixed" /\ (adopt.gen # gen \/ serverErased[p]))
       THEN UNCHANGED <<outbox, badPush, pushAfterErase>>
       ELSE /\ outbox' = [outbox EXCEPT ![p] = FALSE]
            /\ badPush' = (badPush \/ token # p)
            /\ pushAfterErase' = (pushAfterErase \/ erasedByMe[p])
    /\ UNCHANGED <<token, gen, active, lastSel, pending, partition, serverErased,
                   erasedMark, Erasure, inflight, badErase, badDelete,
                   badSignOut>>

\* This device erases its own profile (erasure.ts): stop sync, mark erased,
\* server erase, then delete the partition and sign out. Current: the erased
\* flag lives in memory. Fixed: a durable mark is "asked" before the server
\* call, "confirmed" after its receipt and gone after the local delete.
\* trace: not observed (erasure.ts steps before the local delete; SilentErase takes it before an EraseLocalDelete line)
EraseStart ==
    /\ active # None /\ erasingMem = None
    /\ erasingMem' = active
    /\ adopt' = NoReq
    /\ erasedMark' = IF Design = "fixed" THEN [erasedMark EXCEPT ![active] = "asked"]
                     ELSE erasedMark
    /\ UNCHANGED <<token, gen, active, lastSel, pending, partition, outbox,
                   serverErased, erasedByMe, inflight, Flags>>

\* The server erases the profile of the token the request carries. Current: the
\* token of whoever is signed in at send time. Fixed: the account session
\* refuses the request when its own account is no longer signed in.
EraseServerCall ==
    /\ erasingMem # None /\ token # None
    /\ ~erasedByMe[erasingMem]
    /\ Design = "fixed" => token = erasingMem
    /\ serverErased' = [serverErased EXCEPT ![token] = TRUE]
    /\ badDelete' = (badDelete \/ token # erasingMem)
    /\ erasedByMe' = [erasedByMe EXCEPT ![erasingMem] = TRUE]
    /\ UNCHANGED <<token, gen, active, lastSel, pending, partition, outbox,
                   erasedMark, erasingMem, inflight, adopt, badPush, badErase,
                   pushAfterErase, badSignOut>>

\* The receipt of the server call arrived. The step is optional, because a mark
\* that cannot be written does not stop the local delete.
\* trace: not observed (the local delete does not wait for it)
ConfirmErased ==
    /\ Design = "fixed"
    /\ erasingMem # None /\ erasedByMe[erasingMem]
    /\ erasedMark[erasingMem] = "asked"
    /\ erasedMark' = [erasedMark EXCEPT ![erasingMem] = "confirmed"]
    /\ UNCHANGED <<token, gen, active, lastSel, pending, partition, outbox,
                   serverErased, Erasure, inflight, adopt, Flags>>

\* A start after a crash deletes the partition of a confirmed erasure.
\* trace: not observed (the lifecycle test has no durable mark)
FinishMarked(s) ==
    /\ erasedMark[s] = "confirmed" /\ erasingMem # s
    /\ LocalErase(s)
    /\ erasedMark' = [erasedMark EXCEPT ![s] = None]
    /\ UNCHANGED <<token, gen, active, lastSel, pending, serverErased, Erasure,
                   inflight, adopt, badPush, pushAfterErase, badDelete,
                   badSignOut>>

\* The server names the profile, so the erasure that got no answer did not happen.
\* trace: not observed (the lifecycle test has no durable mark)
DropUnanswered(s) ==
    /\ erasedMark[s] = "asked" /\ erasingMem # s
    /\ token = s /\ ~serverErased[s]
    /\ erasedMark' = [erasedMark EXCEPT ![s] = None]
    /\ UNCHANGED <<token, gen, active, lastSel, pending, partition, outbox,
                   serverErased, Erasure, inflight, adopt, Flags>>

\* Then the tab signs out. Fixed: not when another account signed in since.
EraseLocalDelete ==
    /\ erasingMem # None /\ erasedByMe[erasingMem]
    /\ LocalErase(erasingMem)
    /\ erasedMark' = [erasedMark EXCEPT ![erasingMem] = None]
    /\ erasingMem' = None
    /\ LET other == token \notin {None, erasingMem} IN
       IF Design = "fixed" /\ other
       THEN /\ active' = IF active = erasingMem THEN None ELSE active
            /\ UNCHANGED <<token, gen, pending, badSignOut>>
       ELSE /\ active' = None
            /\ token' = None /\ gen' = IF gen < MaxGen THEN gen + 1 ELSE gen
            /\ pending' = FALSE
            /\ badSignOut' = (badSignOut \/ other)
    /\ UNCHANGED <<lastSel, serverErased, erasedByMe, inflight, adopt, badPush,
                   pushAfterErase, badDelete>>

\* Reload or crash of tab 1: memory is gone, durable state stays. The tab
\* reads the shared session again on start.
\* trace: not observed (the lifecycle test does not reload the tab)
Reload ==
    /\ active' = None /\ lastSel' = None
    /\ erasingMem' = None /\ adopt' = NoReq /\ inflight' = NoReq
    /\ pending' = (token # None)
    /\ UNCHANGED <<token, gen, partition, outbox, serverErased, erasedMark,
                   erasedByMe, Flags>>

(* The services that follow the account. They share only token and gen with the
   partition part and with each other, so ServiceSpec checks them without it,
   one service per config. *)

Login(a) == [subj |-> a.subj, gen |-> a.gen]
Call(op, a) == [op |-> op, subj |-> a.subj, gen |-> a.gen, sent |-> FALSE]
Without(q, i) == SubSeq(q, 1, i - 1) \o SubSeq(q, i + 1, Len(q))
Room(v) == Len(calls[v]) + Cardinality(starting[v]) < MaxCalls

\* A sign-out that s asked for arrives after another account signed in.
\* Current: it ends whatever session there is. Fixed: it does nothing.
\* trace: not observed (the fixed design takes no step)
LateSignOut(s) ==
    /\ Design = "current"
    /\ gen \in 2..(MaxGen - 1) /\ token \notin {None, s}
    /\ token' = None /\ gen' = gen + 1 /\ pending' = TRUE
    /\ badSignOut' = TRUE
    /\ UNCHANGED <<active, lastSel, partition, outbox, serverErased, erasedMark,
                   Erasure, inflight, adopt, badPush, badErase,
                   pushAfterErase, badDelete, owner, user, starting, calls,
                   started, orphan, badCall, Asked>>

\* The app starts service v for the signed-in account. Fixed: a start for the
\* store resets the store first when the previous account never ended it.
Start(v) ==
    LET a == [subj |-> token, gen |-> gen] IN
    /\ token # None /\ a \notin started[v] /\ Room(v)
    /\ started' = [started EXCEPT ![v] = @ \cup {a}]
    /\ starting' = [starting EXCEPT ![v] = @ \cup {a}]
    /\ owner' = [owner EXCEPT ![v] = a]
    /\ calls' = IF Design = "fixed" /\ v = "store" /\ owner[v] # NoReq
                THEN [calls EXCEPT ![v] = Append(@, Call("clear", owner[v]))]
                ELSE calls
    /\ UNCHANGED <<user, orphan, badCall, local>>

\* The start has what it needs: the entitlement with the suite subject (store),
\* the device token (push) or the loaded client (analytics). Fixed: it ends
\* here when another login or an end replaced it.
\* trace: not observed (the end of a wait reaches no service; SilentService takes it)
Prepare(v, a) ==
    /\ a \in starting[v]
    /\ starting' = [starting EXCEPT ![v] = @ \ {a}]
    /\ calls' = IF Design = "fixed" /\ owner[v] # a
                THEN calls
                ELSE [calls EXCEPT ![v] = Append(@, Call("set", a))]
    /\ badCall' = (badCall \/ (Design = "current" /\ v = "store" /\ token # a.subj))
    /\ UNCHANGED <<owner, user, started, orphan, local>>

\* The account session rejects the token of a start whose account is gone.
\* trace: not observed (no call reaches the service; SilentService takes it)
Refuse(v, a) ==
    /\ Design = "fixed"
    /\ a \in starting[v] /\ token # a.subj
    /\ starting' = [starting EXCEPT ![v] = @ \ {a}]
    /\ UNCHANGED <<owner, user, calls, started, orphan, badCall, local>>

\* Whether the fixed design lets call c of service v out when its turn comes.
\* The store call needs no token of the session: Prepare read the entitlement.
Allowed(v, c) ==
    /\ c.op = "set" => owner[v] = Login(c)
    /\ (v = "push" \/ (v = "analytics" /\ c.op = "set")) => token = c.subj

\* Call i of service v leaves the device. Current: at once, with the token of
\* whoever is signed in. Fixed: after every earlier call has finished.
Send(v, i) ==
    /\ i \in 1..Len(calls[v]) /\ ~calls[v][i].sent
    /\ Design = "fixed" => i = 1 /\ Allowed(v, calls[v][i])
    /\ calls' = [calls EXCEPT ![v][i].sent = TRUE]
    /\ badCall' = (badCall \/ (v = "push" /\ token # calls[v][i].subj))
    /\ UNCHANGED <<owner, user, starting, started, orphan, local>>

\* The fixed design drops the call instead. An unregister is also dropped when
\* the device remembers no token. The server then keeps what it has.
\* trace: not observed (no call reaches the service; SilentService takes it)
Drop(v) ==
    /\ Design = "fixed"
    /\ calls[v] # <<>> /\ ~Head(calls[v]).sent
    /\ LET c == Head(calls[v]) IN
       /\ \/ ~Allowed(v, c)
          \/ v = "push" /\ c.op = "clear" /\ (user[v] = None \/ orphan[v])
       /\ orphan' = [orphan EXCEPT ![v] = @ \/ (c.op = "clear" /\ user[v] # None)]
    /\ calls' = [calls EXCEPT ![v] = Tail(@)]
    /\ UNCHANGED <<owner, user, starting, started, badCall, local>>

\* The service has done call i. A push server removes only the caller's device.
Finish(v, i) ==
    /\ i \in 1..Len(calls[v]) /\ calls[v][i].sent
    /\ LET c == calls[v][i]
           left == IF c.op = "set" THEN c.subj
                   ELSE IF v = "push" /\ user[v] # c.subj THEN user[v]
                   ELSE None
       IN /\ user' = [user EXCEPT ![v] = left]
          /\ orphan' = [orphan EXCEPT ![v] = c.op = "clear" /\ left # None]
    /\ calls' = [calls EXCEPT ![v] = Without(@, i)]
    /\ UNCHANGED <<owner, starting, started, badCall, local>>

\* The app ends service v for login a, maybe after another login started it.
\* Fixed: such a late end does nothing.
End(v, a) ==
    /\ a \in started[v] /\ Room(v)
    /\ owner' = [owner EXCEPT ![v] = IF @ = a THEN NoReq ELSE @]
    /\ calls' = IF Design = "fixed" /\ owner[v] \notin {NoReq, a}
                THEN calls
                ELSE [calls EXCEPT ![v] = Append(@, Call("clear", a))]
    /\ UNCHANGED <<user, starting, started, orphan, badCall, local>>

Service(v) ==
    \/ Start(v) \/ Drop(v)
    \/ \E a \in starting[v] : Prepare(v, a) \/ Refuse(v, a)
    \/ \E i \in 1..Len(calls[v]) : Send(v, i) \/ Finish(v, i)
    \/ \E a \in started[v] : End(v, a)

ServiceNext ==
    \/ ((\E s \in Subjects : SignIn(s)) \/ SignOut) /\ UNCHANGED <<Following, Asked>>
    \/ \E s \in Subjects : LateSignOut(s)
    \/ \E v \in Services : Service(v)

ServiceSpec == Init /\ [][ServiceNext]_vars

(* The API requests share only the token with the other parts, so RequestSpec
   checks them alone. The runtime sees shown, never token. The app unsets it
   while it does not know whose token it has, and it may do so late: until then
   shown still names the account before. A bound request stops when another
   account is shown. A replay also compares the tokens. *)

Told(r) == shown \notin {None, req[r].seen} /\ req[r].seen # None
Another(r) == BindRequests /\ Told(r)
Unknown(r) == shown = None \/ req[r].seen = None
AskTokens(r) == BindRequests /\ req[r].replayed
OtherToken(r) == None \notin {token, req[r].carries} /\ token # req[r].carries
Move(r, phase) == req' = [req EXCEPT ![r].phase = phase]

\* The app shows the subject of the session, or unsets it when a renewed token
\* needs a new confirmation.
ShowSubject ==
    /\ token # None /\ shown # token
    /\ shown' = token
    /\ UNCHANGED <<Following, Device, req, badRequest>>

HideSubject ==
    /\ shown # None
    /\ shown' = None
    /\ UNCHANGED <<Following, Device, req, badRequest>>

\* A screen starts request r for the signed-in account.
BeginRequest(r) ==
    /\ req[r].phase = "idle" /\ token # None
    /\ req' = [req EXCEPT ![r].owner = token, ![r].seen = shown, ![r].phase = "asking"]
    /\ UNCHANGED <<Following, Device, shown, badRequest>>

\* What the token provider may answer. The runtime asks for the first token in
\* the tick in which the request starts. Unless the subjects tell the accounts
\* apart, the provider has to answer for the session it was asked in.
Answers(r) == IF ~req[r].replayed /\ ~Told(r) THEN {req[r].owner, None} ELSE {token, None}

\* A replay without a new token needs the shown account of the start. With one
\* it needs the account of the refused token.
\* trace: not observed (nothing leaves the device; SilentRequestStep takes it)
TakeToken(r) ==
    /\ req[r].phase = "asking" /\ ~Another(r)
    /\ \E t \in Answers(r) :
           /\ AskTokens(r) => IF t = None THEN ~Unknown(r) ELSE t = req[r].carries
           /\ req' = [req EXCEPT ![r].carries = t, ![r].phase = "ready"]
    /\ UNCHANGED <<Following, Device, shown, badRequest>>

SendRequest(r) ==
    /\ req[r].phase = "ready" /\ ~Another(r)
    /\ Move(r, "sent")
    /\ badRequest' = (badRequest \/ req[r].carries \notin {None, req[r].owner})
    /\ UNCHANGED <<Following, Device, shown>>

ServeRequest(r) ==
    /\ req[r].phase = "sent"
    /\ Move(r, "served")
    /\ UNCHANGED <<Following, Device, shown, badRequest>>

\* The server answers 503. The runtime sends the same request again after a wait.
RetryRequest(r) ==
    /\ req[r].phase = "sent" /\ ~req[r].retried
    /\ req' = [req EXCEPT ![r].phase = "ready", ![r].retried = TRUE]
    /\ UNCHANGED <<Following, Device, shown, badRequest>>

\* The server answers 401, because the token has expired. The runtime asks the
\* token provider for the current token, twice when the first answer is none.
DenyRequest(r) ==
    /\ req[r].phase = "sent"
    /\ req' = [req EXCEPT ![r].phase = "denied",
                           ![r].asked = IF token = None THEN gen - 1 ELSE gen]
    /\ UNCHANGED <<Following, Device, shown, badRequest>>

\* A session change interrupts a call of the token provider, which then answers
\* none. After two of them the runtime takes nobody to be signed in.
Interrupted(r) == gen >= req[r].asked + 2

\* A first 401 is about the session that is current now, or nobody is signed in.
AboutCurrent(r) ==
    \/ ~BindRequests
    \/ shown = req[r].seen
    \/ TokensDecide /\ token \in {None, req[r].carries}

\* The runtime calls onUnauthorized, which every app in this model passes.
RecoverRequest(r) ==
    /\ req[r].phase = "denied" /\ ~req[r].replayed
    /\ ~Another(r) /\ (AboutCurrent(r) \/ (TokensDecide /\ Interrupted(r)))
    /\ Move(r, "recovering")
    /\ UNCHANGED <<Following, Device, shown, badRequest>>

\* onUnauthorized asks for the one replay.
\* trace: not observed (nothing leaves the device; SilentRequestStep takes it)
ReplayRequest(r) ==
    /\ req[r].phase = "recovering" /\ ~Another(r)
    /\ req' = [req EXCEPT ![r].phase = "asking", ![r].replayed = TRUE, ![r].retried = FALSE]
    /\ UNCHANGED <<Following, Device, shown, badRequest>>

\* The check after a first 401 finds a renewed token of the same account. The
\* runtime replays with that token and calls no hook.
\* trace: not observed (nothing leaves the device; SilentRequestStep takes it)
ReplayRenewed(r) ==
    /\ req[r].phase = "denied" /\ ~req[r].replayed /\ ~Another(r)
    /\ BindRequests /\ TokensDecide
    /\ token # None /\ token = req[r].carries
    /\ req' = [req EXCEPT ![r].phase = "ready", ![r].replayed = TRUE, ![r].retried = FALSE]
    /\ UNCHANGED <<Following, Device, shown, badRequest>>

\* The caller gets the 401: one that nothing assigns to the current session, a
\* second one, no replay, or a replay whose old or new token names no account.
FailRequest(r) ==
    /\ ~Another(r)
    /\ \/ req[r].phase = "recovering"
       \/ req[r].phase = "denied" /\ req[r].replayed
       \/ /\ req[r].phase = "denied" /\ ~AboutCurrent(r)
          /\ TokensDecide => ~OtherToken(r)
       \/ req[r].phase = "asking" /\ AskTokens(r)
    /\ Move(r, "failed")
    /\ UNCHANGED <<Following, Device, shown, badRequest>>

\* The caller gets account_changed. After "served" the server has done the
\* request, and only its answer does not reach the caller.
RefuseRequest(r) ==
    /\ \/ /\ req[r].phase \in {"asking", "ready", "served", "denied", "recovering"}
          /\ Another(r)
       \/ req[r].phase = "asking" /\ AskTokens(r) /\ OtherToken(r)
       \/ req[r].phase = "denied" /\ BindRequests /\ OtherToken(r)
    /\ Move(r, "refused")
    /\ UNCHANGED <<Following, Device, shown, badRequest>>

RequestStep(r) ==
    \/ TakeToken(r) \/ SendRequest(r) \/ ServeRequest(r) \/ RetryRequest(r)
    \/ DenyRequest(r) \/ RecoverRequest(r) \/ ReplayRequest(r)
    \/ ReplayRenewed(r)
    \/ FailRequest(r) \/ RefuseRequest(r)

\* The subject stays stale until HideSubject or ShowSubject, which follow at once
\* in an app that changes it in the same tick.
SwitchSession ==
    /\ (\E s \in Subjects : SignIn(s)) \/ SignOut
    /\ UNCHANGED <<Following, Asked>>

RequestNext ==
    \/ SwitchSession \/ ShowSubject \/ HideSubject
    \/ \E r \in Requests : BeginRequest(r) \/ RequestStep(r)

RequestSpec ==
    /\ Init /\ [][RequestNext]_vars
    /\ \A r \in Requests : WF_vars(RequestStep(r))

Next ==
    /\ \/ \E s \in Subjects : SignIn(s) \/ EraseServerElsewhere(s)
                              \/ FinishMarked(s) \/ DropUnanswered(s)
       \/ SignOut \/ Deliver \/ Edit \/ Request \/ Respond \/ Recheck \/ Push
       \/ EraseStart \/ EraseServerCall \/ ConfirmErased \/ EraseLocalDelete
       \/ Reload
    /\ UNCHANGED <<Following, Asked>>

Spec == Init /\ [][Next]_vars

(* Invariants *)

\* Every push from partition p carries subject(p)'s token (F-53).
PushCarriesOwnToken == ~badPush

\* Only partitions of erased subjects are deleted, by a profile_erased signal
\* (F-38) and by a start that finds a mark.
EraseTouchesOnlyErased == ~badErase

\* A partition whose erasure the server confirmed never opens again.
ConfirmedStaysClosed ==
    \A s \in Subjects :
        erasedMark[s] = "confirmed" /\ erasingMem # s => active # s

\* No push for s after this device erased s on the server (F-54).
NoPushAfterErase == ~pushAfterErase

\* A deletion erases the profile of the account that asked for it.
DeletionHitsOwnProfile == ~badDelete

\* Every entitlement read and push request carries its own account's token.
CallCarriesOwnToken == ~badCall

\* No request that started for one account carries another account's token.
RequestCarriesOwnToken == ~badRequest

\* Every request that starts is served, failed or refused.
RequestSettles ==
    \A r \in Requests :
        req[r].phase = "asking" ~> req[r].phase \in {"served", "failed", "refused"}

\* No caller gets a first 401 while the token still names the request's account.
RecoversOwnAccount ==
    [][\A r \in Requests :
           req[r].phase = "denied" /\ ~req[r].replayed /\ req'[r].phase = "failed"
           => token \notin {None, req[r].carries}]_vars

\* A sign-out ends only the session of the account that asked for it.
SignOutEndsOwnSession == ~badSignOut

Settled(v) == starting[v] = {} /\ calls[v] = <<>>

\* Once a service has nothing left to do, it acts for the account that started
\* it last, or for nobody after that account ended it. Excluded: a push server
\* that an unregister could not reach, and an account that is signed out.
ServiceFollowsAccount ==
    \A v \in Services : Settled(v) =>
        /\ owner[v] = NoReq => user[v] = None \/ orphan[v]
        /\ owner[v] = [subj |-> token, gen |-> gen] => user[v] = token

=============================================================================
