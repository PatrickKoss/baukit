------------------------- MODULE ErasedPartitionOwner -------------------------
\* M-15: which local partition a refused token erases when no profile is confirmed.
\* Guards: typescript/packages/data-contracts/src/partition-owner.ts
\* Guards: typescript/packages/api-runtime/src/token-account.ts
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `t = owner[p]` -> `t.iat = owner[p].iat` with ErasedPartitionOwner_unnamed_session_fixed
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `t.iat > owner[p].iat` -> `t.iat # owner[p].iat` with ErasedPartitionOwner_unnamed_session_fixed
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `Matches(p, t) == ~ComparesTime \/` -> `Matches(p, t) == FALSE /\`
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `TokensNameSession => t.sid = owner[p].sid` -> `TRUE`
\* Omits: typescript/packages/data-contracts/src/scoped-lifecycle.ts::purgeSignedOutPartitions (deletes by time without use, not by a refused token)
\* Synced: 137528825912265d7f7d27b931a7bdbc9a9701d1
(* One account on one device. It signs in several times, the server erases its
   profile and a later sign-in gets a new one. The registry keeps, per local
   partition, the token that confirmed its profile. The app starts again, so it
   knows no profile, and answers arrive in any order. The clock counts whole
   seconds, as `iat` and `auth_time` do. See README.md for the mapping. *)
EXTENDS Naturals, FiniteSets, Sequences

CONSTANTS
    MaxTime,
    MaxSessions,
    MaxTokens,
    OldSessionsRenew,  \* a session can still renew after a newer sign-in
    TokensNameSession, \* tokens carry `sid`
    ComparesTime       \* the registry compares the tokens before it erases

ASSUME {OldSessionsRenew, TokensNameSession, ComparesTime} \subseteq BOOLEAN

Profiles == 1..MaxSessions
NoToken == [id |-> 0, sid |-> 0, iat |-> 0]

VARIABLES
    now,
    signedInAt, \* session -> second of its sign-in
    tokens,     \* tokens issued so far
    live,       \* the server's profile of the account, 0 without one
    created,    \* profiles created so far; the last one has this number
    erasedAt,   \* the server's fence, 0 before the first erasure
    confirms,   \* answers that confirm a profile, on their way
    refusals,   \* tokens refused with profile_erased, on their way
    owner,      \* profile -> the token recorded for its partition, or NoToken
    badErase,   \* a partition of the live profile was erased
    missed      \* a newer refused token of the confirming session erased nothing

vars == <<now, signedInAt, tokens, live, created, erasedAt, confirms, refusals,
          owner, badErase, missed>>

Init ==
    /\ now = 1
    /\ signedInAt = <<>>
    /\ tokens = {}
    /\ live = 0
    /\ created = 0
    /\ erasedAt = 0
    /\ confirms = {}
    /\ refusals = {}
    /\ owner = [p \in Profiles |-> NoToken]
    /\ badErase = FALSE
    /\ missed = FALSE

Tick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ UNCHANGED <<signedInAt, tokens, live, created, erasedAt, confirms, refusals,
                   owner, badErase, missed>>

Issue(s) ==
    /\ Cardinality(tokens) < MaxTokens
    /\ tokens' = tokens \cup {[id |-> Cardinality(tokens) + 1, sid |-> s, iat |-> now]}

SignIn ==
    /\ Len(signedInAt) < MaxSessions
    /\ signedInAt' = Append(signedInAt, now)
    /\ Issue(Len(signedInAt'))
    /\ UNCHANGED <<now, live, created, erasedAt, confirms, refusals, owner, badErase, missed>>

Renew(s) ==
    /\ OldSessionsRenew \/ s = Len(signedInAt)
    /\ Issue(s)
    /\ UNCHANGED <<now, signedInAt, live, created, erasedAt, confirms, refusals,
                   owner, badErase, missed>>

\* The fence refuses a sign-in that is not newer than the erasure.
IsFenced(t) == signedInAt[t.sid] <= erasedAt

Ask(t) ==
    /\ IF IsFenced(t)
         THEN /\ refusals' = refusals \cup {t}
              /\ UNCHANGED <<live, created, confirms>>
         ELSE LET p == IF live = 0 THEN created + 1 ELSE live
              IN /\ live' = p
                 /\ created' = IF live = 0 THEN created + 1 ELSE created
                 /\ confirms' = confirms \cup {[profile |-> p, token |-> t]}
                 /\ UNCHANGED refusals
    /\ UNCHANGED <<now, signedInAt, tokens, erasedAt, owner, badErase, missed>>

EraseOnServer ==
    /\ live # 0
    /\ live' = 0
    /\ erasedAt' = now
    /\ UNCHANGED <<now, signedInAt, tokens, created, confirms, refusals, owner, badErase, missed>>

TakeConfirm(c) ==
    /\ confirms' = confirms \ {c}
    /\ owner' = IF owner[c.profile].iat > c.token.iat
                  THEN owner
                  ELSE [owner EXCEPT ![c.profile] = c.token]
    /\ UNCHANGED <<now, signedInAt, tokens, live, created, erasedAt, refusals, badErase, missed>>

SameSession(p, t) == TokensNameSession => t.sid = owner[p].sid

Matches(p, t) == ~ComparesTime \/
    (SameSession(p, t) /\ (t.iat > owner[p].iat \/ t = owner[p]))

TakeRefusal(t) ==
    LET known == {p \in Profiles : owner[p] # NoToken}
        erased == {p \in known : Matches(p, t)}
        due == {p \in known : owner[p].sid = t.sid /\ owner[p].iat < t.iat}
    IN /\ refusals' = refusals \ {t}
       /\ owner' = [p \in Profiles |-> IF p \in erased THEN NoToken ELSE owner[p]]
       /\ badErase' = (badErase \/ live \in erased)
       /\ missed' = (missed \/ ~(due \subseteq erased))
       /\ UNCHANGED <<now, signedInAt, tokens, live, created, erasedAt, confirms>>

Next ==
    \/ Tick
    \/ SignIn
    \/ \E s \in 1..Len(signedInAt) : Renew(s)
    \/ \E t \in tokens : Ask(t)
    \/ EraseOnServer
    \/ \E c \in confirms : TakeConfirm(c)
    \/ \E t \in refusals : TakeRefusal(t)

Spec == Init /\ [][Next]_vars

KeepsLiveProfile == ~badErase
ErasesAfterRestart == ~missed
===============================================================================
