--------------------------- MODULE ProviderGrant ---------------------------
\* M-16: the refresh token of one connected provider, its renewals and a disconnect.
\* Guards: rust/crates/baukit-integrations/src/token_renewal
\* Guards: rust/crates/baukit-credential-vault/src/version.rs
\* Mutant: models/ProviderGrant/ProviderGrant.tla: `/\ (claim = r \/ ~Claims)` -> `/\ TRUE`
\* Mutant: models/ProviderGrant/ProviderGrant.tla: `vault = read[r] \/ ~Versioned` -> `vault # 0`
\* Mutant: models/ProviderGrant/ProviderGrant.tla: `vault = read[r] \/ ~Versioned` -> `vault <= read[r]`
\* Mutant: models/ProviderGrant/ProviderGrant.tla: `/\ read[r] # refused` -> `/\ TRUE`
\* Omits: rust/crates/baukit-integrations/src/token_renewal/postgres.rs::forget (it deletes the row of a removed connection only when no claim runs, and no token of a removed connection comes back)
\* Synced: fb97420a5fa9007ec9debb566723a2ae93ef7026
(* The provider accepts a refresh token once. It revokes the whole grant when
   it sees an older one of that grant. A renewal claims the connection, reads
   the token, records its request, asks, stores the answer and ends its claim.
   Any step can be the last one of its process, and any answer can get lost.
   See README.md for the mapping to baukit-integrations. *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Runs,           \* renewals, each one attempt with its own claim id
    MaxToken,       \* tokens are numbered in the order the provider makes them
    Claims,         \* FALSE: renewals ask without a claim
    Versioned,      \* FALSE: a store replaces whatever the vault holds
    RecordRefusal   \* FALSE: nobody writes down that the provider refused a token

ASSUME {Claims, Versioned, RecordRefusal} \subseteq BOOLEAN

NoRun == "none"

VARIABLES
    made,       \* the newest token
    live,       \* the token that the provider accepts, 0 after it revoked the grant
    first,      \* the first token of the grant that the provider knows
    vault,      \* the stored token, 0 without a connection
    connected,  \* the owner wants the connection
    newest,     \* the newest token that was ever stored
    claim,      \* the run that holds the connection
    refused,    \* the token that the store knows as refused
    denied,     \* tokens whose refusal reached a run that ended its claim
    replaced,   \* tokens whose successor was stored
    phase,      \* run -> where it is
    read,       \* run -> the token it read
    got         \* run -> the token that the provider gave it

vars == <<made, live, first, vault, connected, newest, claim, refused, denied,
          replaced, phase, read, got>>

Max(a, b) == IF a > b THEN a ELSE b

Init ==
    /\ made = 1
    /\ live = 1
    /\ first = 1
    /\ vault = 1
    /\ connected = TRUE
    /\ newest = 1
    /\ claim = NoRun
    /\ refused = 0
    /\ denied = {}
    /\ replaced = {}
    /\ phase = [r \in Runs |-> "idle"]
    /\ read = [r \in Runs |-> 0]
    /\ got = [r \in Runs |-> 0]

\* The lease before the request is short, so it can end while its run is only
\* slow. The one of the request outlives the run.
Abandoned ==
    IF claim = NoRun THEN TRUE ELSE phase[claim] \in {"claimed", "read", "dead"}

Claim(r) ==
    /\ phase[r] = "idle"
    /\ Abandoned \/ ~Claims
    /\ claim' = r
    /\ phase' = [phase EXCEPT ![r] = "claimed"]
    /\ UNCHANGED <<made, live, first, vault, connected, newest, refused, denied,
                   replaced, read, got>>

Read(r) ==
    /\ phase[r] = "claimed"
    /\ read' = [read EXCEPT ![r] = vault]
    /\ phase' = [phase EXCEPT ![r] = "read"]
    /\ UNCHANGED <<made, live, first, vault, connected, newest, claim, refused,
                   denied, replaced, got>>

\* The record of the request extends the lease in the same statement, and only
\* the run that still holds the claim gets it.
Ask(r) ==
    /\ phase[r] = "read"
    /\ (claim = r \/ ~Claims)
    /\ read[r] # 0
    /\ read[r] # refused
    /\ phase' = [phase EXCEPT ![r] = "asking"]
    /\ UNCHANGED <<made, live, first, vault, connected, newest, claim, refused,
                   denied, replaced, read, got>>

\* The request does not reach the provider.
Unreached(r) ==
    /\ phase[r] = "asking"
    /\ phase' = [phase EXCEPT ![r] = "over"]
    /\ UNCHANGED <<made, live, first, vault, connected, newest, claim, refused,
                   denied, replaced, read, got>>

Grant(r, heard) ==
    /\ phase[r] = "asking"
    /\ read[r] = live
    /\ made < MaxToken
    /\ made' = made + 1
    /\ live' = made + 1
    /\ got' = [got EXCEPT ![r] = made + 1]
    /\ phase' = [phase EXCEPT ![r] = IF heard THEN "answered" ELSE "over"]
    /\ UNCHANGED <<first, vault, connected, newest, claim, refused, denied,
                   replaced, read>>

\* An old token of the grant that the provider knows revokes that grant. One
\* from before the owner connected again changes nothing.
Refuse(r, heard) ==
    /\ phase[r] = "asking"
    /\ read[r] # live
    /\ live' = IF read[r] >= first THEN 0 ELSE live
    /\ phase' = [phase EXCEPT ![r] = IF heard THEN "denied" ELSE "over"]
    /\ UNCHANGED <<made, first, vault, connected, newest, claim, refused, denied,
                   replaced, read, got>>

Store(r) ==
    /\ phase[r] = "answered"
    /\ IF vault = read[r] \/ ~Versioned
       THEN /\ vault' = got[r]
            /\ newest' = Max(newest, got[r])
            /\ replaced' = replaced \cup {read[r]}
       ELSE UNCHANGED <<vault, newest, replaced>>
    /\ phase' = [phase EXCEPT ![r] = "over"]
    /\ UNCHANGED <<made, live, first, connected, claim, refused, denied, read, got>>

\* A run ends its claim after the store, after an answer without a token, when
\* it may not ask, or when the database stayed away until its lease was over.
End(r) ==
    /\ phase[r] \in {"claimed", "read", "answered", "denied", "over"}
    /\ claim' = IF claim = r THEN NoRun ELSE claim
    /\ IF phase[r] = "denied"
       THEN /\ denied' = denied \cup {read[r]}
            /\ refused' = IF RecordRefusal THEN read[r] ELSE refused
       ELSE UNCHANGED <<denied, refused>>
    /\ phase' = [phase EXCEPT ![r] = "done"]
    /\ UNCHANGED <<made, live, first, vault, connected, newest, replaced, read, got>>

\* The process dies. What the provider did stays.
Kill(r) ==
    /\ phase[r] \in {"claimed", "read", "answered", "denied", "over"}
    /\ phase' = [phase EXCEPT ![r] = "dead"]
    /\ UNCHANGED <<made, live, first, vault, connected, newest, claim, refused,
                   denied, replaced, read, got>>

Disconnect ==
    /\ connected
    /\ connected' = FALSE
    /\ vault' = 0
    /\ UNCHANGED <<made, live, first, newest, claim, refused, denied, replaced,
                   phase, read, got>>

\* The owner goes through the consent page, also while an old connection exists.
Connect ==
    /\ made < MaxToken
    /\ made' = made + 1
    /\ live' = made + 1
    /\ first' = made + 1
    /\ vault' = made + 1
    /\ newest' = made + 1
    /\ connected' = TRUE
    /\ UNCHANGED <<claim, refused, denied, replaced, phase, read, got>>

Next ==
    \/ \E r \in Runs :
        \/ Claim(r)
        \/ Read(r)
        \/ Ask(r)
        \/ Unreached(r)
        \/ \E heard \in BOOLEAN : Grant(r, heard) \/ Refuse(r, heard)
        \/ Store(r)
        \/ End(r)
        \/ Kill(r)
    \/ Disconnect
    \/ Connect

Spec == Init /\ [][Next]_vars

(* Invariants *)

\* No two requests with one token at a time, and none beside an answer that
\* waits for its store.
OneRequestPerToken ==
    \A r, s \in Runs :
        r # s /\ phase[r] = "asking" /\ phase[s] \in {"asking", "answered"}
            => read[r] # read[s]

\* A token is not sent again after its successor was stored.
NoRequestAfterStore == \A r \in Runs : phase[r] = "asking" => read[r] \notin replaced

DisconnectStays == ~connected => vault = 0

NoOlderToken == vault \in {0, newest}

\* A refused token is known as refused, so the connection shows "connect again".
RefusalIsVisible == vault # 0 /\ vault \in denied => refused = vault

\* And nobody sends it again.
NoEndlessRetry == \A r \in Runs : phase[r] = "asking" => read[r] \notin denied

=============================================================================
