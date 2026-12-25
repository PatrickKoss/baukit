------------------------- MODULE ErasedPartitionOwner -------------------------
\* M-15: which local partition a refused token erases, also after a restart.
\* Guards: typescript/packages/data-contracts/src/partition-owner.ts
\* Guards: typescript/packages/api-runtime/src/token-account.ts
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `t = owner[p]` -> `t.iat = owner[p].iat` with ErasedPartitionOwner_unnamed_session_fixed
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `t.iat > owner[p].iat` -> `t.iat # owner[p].iat` with ErasedPartitionOwner_unnamed_session_fixed
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `Matches(p, t) == ~ComparesTime \/` -> `Matches(p, t) == FALSE /\`
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `TokensNameSession => t.sid = owner[p].sid` -> `TRUE`
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `ReportHolds(o, t) == t.iat >= o.iat` -> `ReportHolds(o, t) == TRUE`
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `refused' = IF StoresReports THEN refused ELSE` -> `refused' =`
\* Omits: typescript/packages/data-contracts/src/scoped-lifecycle.ts::purgeSignedOutPartitions (deletes by time without use, not by a refused token)
\* Synced: 137528825912265d7f7d27b931a7bdbc9a9701d1
(* One account on one device. It signs in several times, the server erases its
   profile and a later sign-in gets a new one. The registry keeps, per local
   partition, the token that confirmed its profile, and a refused token that
   names the open profile. The app can end at any time, and then it knows no
   profile. Answers arrive in any order. The clock counts whole
   seconds, as `iat` and `auth_time` do. See README.md for the mapping. *)
EXTENDS Naturals, FiniteSets, Sequences

CONSTANTS
    MaxTime,
    MaxSessions,
    MaxTokens,
    OldSessionsRenew,  \* a session can still renew after a newer sign-in
    TokensNameSession, \* tokens carry `sid`
    ComparesTime,      \* the registry compares the tokens before it erases
    StoresReports      \* the registry keeps the report about an open profile

ASSUME {OldSessionsRenew, TokensNameSession, ComparesTime, StoresReports} \subseteq BOOLEAN

Profiles == 1..MaxSessions
NoToken == [id |-> 0, sid |-> 0, iat |-> 0]
NoTokens == [p \in Profiles |-> NoToken]
Nothing == [profile |-> 0, token |-> NoToken]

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
    open,       \* the answer that opened the selected partition, or Nothing
    refused,    \* profile -> the refused token kept until its partition closes
    reported,   \* the same, never forgotten before the partition is judged
    badErase,   \* a partition of the live profile was erased
    missed,     \* a newer refused token of the confirming session erased nothing
    leftBehind, \* a partition outlived a close or a start although its report held
    overruled   \* a report erased a partition that a newer token had confirmed

vars == <<now, signedInAt, tokens, live, created, erasedAt, confirms, refusals,
          owner, open, refused, reported, badErase, missed, leftBehind, overruled>>
server == <<now, signedInAt, tokens, live, created, erasedAt>>
device == <<owner, open, refused, reported, badErase, missed, leftBehind, overruled>>

Init ==
    /\ now = 1
    /\ signedInAt = <<>>
    /\ tokens = {}
    /\ live = 0
    /\ created = 0
    /\ erasedAt = 0
    /\ confirms = {}
    /\ refusals = {}
    /\ owner = NoTokens
    /\ open = Nothing
    /\ refused = NoTokens
    /\ reported = NoTokens
    /\ badErase = FALSE
    /\ missed = FALSE
    /\ leftBehind = FALSE
    /\ overruled = FALSE

Tick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ UNCHANGED <<signedInAt, tokens, live, created, erasedAt, confirms, refusals, device>>

Issue(s) ==
    /\ Cardinality(tokens) < MaxTokens
    /\ tokens' = tokens \cup {[id |-> Cardinality(tokens) + 1, sid |-> s, iat |-> now]}

SignIn ==
    /\ Len(signedInAt) < MaxSessions
    /\ signedInAt' = Append(signedInAt, now)
    /\ Issue(Len(signedInAt'))
    /\ UNCHANGED <<now, live, created, erasedAt, confirms, refusals, device>>

Renew(s) ==
    /\ OldSessionsRenew \/ s = Len(signedInAt)
    /\ Issue(s)
    /\ UNCHANGED <<now, signedInAt, live, created, erasedAt, confirms, refusals, device>>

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
    /\ UNCHANGED <<now, signedInAt, tokens, erasedAt, device>>

EraseOnServer ==
    /\ live # 0
    /\ live' = 0
    /\ erasedAt' = now
    /\ UNCHANGED <<now, signedInAt, tokens, created, confirms, refusals, device>>

ReportHolds(o, t) == t.iat >= o.iat

\* Every transition judges the reports of closed partitions. Unlike a report without
\* a profile it names the profile, so the session does not matter.
Due(kept, owners) ==
    {p \in Profiles : owners[p] # NoToken /\ kept[p] # NoToken /\ ReportHolds(owners[p], kept[p])}

\* No partition is open here, so each report ends with its partition or is taken back.
Judge(owners, erased) ==
    /\ owner' = [p \in Profiles |-> IF p \in erased THEN NoToken ELSE owners[p]]
    /\ refused' = NoTokens
    /\ reported' = NoTokens
    /\ badErase' = (badErase \/ live \in erased)
    /\ leftBehind' = (leftBehind \/ \E p \in Profiles \ erased :
           reported[p] # NoToken /\ owners[p] # NoToken /\ reported[p].iat >= owners[p].iat)

Overrules(erased, owners) ==
    \E p \in erased : reported[p] # NoToken /\ reported[p].iat < owners[p].iat

TakeConfirm(c) ==
    LET confirmed == IF owner[c.profile].iat > c.token.iat
                       THEN owner
                       ELSE [owner EXCEPT ![c.profile] = c.token]
        erased == Due(refused, confirmed)
    IN /\ open = Nothing
       /\ confirms' = confirms \ {c}
       /\ Judge(confirmed, erased)
       /\ overruled' = (overruled \/ Overrules(erased, confirmed))
       /\ open' = IF c.profile \in erased THEN Nothing ELSE c
       /\ UNCHANGED <<server, refusals, missed>>

Close ==
    LET erased == Due(refused, owner)
    IN /\ Judge(owner, erased)
       /\ overruled' = (overruled \/ Overrules(erased, owner))
       /\ open' = Nothing
       /\ UNCHANGED <<server, confirms, refusals, missed>>

\* The app ends without closing the partition.
Restart ==
    /\ open # Nothing
    /\ open' = Nothing
    /\ refused' = IF StoresReports THEN refused ELSE NoTokens
    /\ UNCHANGED <<server, confirms, refusals, owner, reported, badErase, missed,
                   leftBehind, overruled>>

SameSession(p, t) == TokensNameSession => t.sid = owner[p].sid

Matches(p, t) == ~ComparesTime \/
    (SameSession(p, t) /\ (t.iat > owner[p].iat \/ t = owner[p]))

\* No profile is confirmed, so the report names only the account.
TakeRefusal(t) ==
    LET known == {p \in Profiles : owner[p] # NoToken}
        reports == Due(refused, owner)
        erased == {p \in known : Matches(p, t)} \cup reports
        due == {p \in known : owner[p].sid = t.sid /\ owner[p].iat < t.iat}
    IN /\ open = Nothing
       /\ refusals' = refusals \ {t}
       /\ Judge(owner, erased)
       /\ overruled' = (overruled \/ Overrules(reports, owner))
       /\ missed' = (missed \/ ~(due \subseteq erased))
       /\ UNCHANGED <<server, confirms, open>>

\* The session that opened the partition is refused, so the report names its profile.
TakeNamedRefusal(t) ==
    LET p == open.profile
        isNews == t.iat >= owner[p].iat /\ (refused[p] = NoToken \/ t.iat > refused[p].iat)
    IN /\ open # Nothing
       /\ t.sid = open.token.sid
       /\ refusals' = refusals \ {t}
       /\ refused' = IF isNews THEN [refused EXCEPT ![p] = t] ELSE refused
       /\ reported' = IF isNews THEN [reported EXCEPT ![p] = t] ELSE reported
       /\ UNCHANGED <<server, confirms, owner, open, badErase, missed, leftBehind, overruled>>

Next ==
    \/ Tick
    \/ SignIn
    \/ \E s \in 1..Len(signedInAt) : Renew(s)
    \/ \E t \in tokens : Ask(t)
    \/ EraseOnServer
    \/ \E c \in confirms : TakeConfirm(c)
    \/ Close
    \/ Restart
    \/ \E t \in refusals : TakeRefusal(t) \/ TakeNamedRefusal(t)

Spec == Init /\ [][Next]_vars

KeepsLiveProfile == ~badErase
ErasesAfterRestart == ~missed
ErasesReportedProfile == ~leftBehind
KeepsNewerConfirmation == ~overruled
===============================================================================
