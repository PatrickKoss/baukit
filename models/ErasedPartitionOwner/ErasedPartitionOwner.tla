------------------------- MODULE ErasedPartitionOwner -------------------------
\* M-15: which local partition a refused token erases, also after a restart.
\* Guards: typescript/packages/data-contracts/src/partition-owner.ts
\* Guards: typescript/packages/api-runtime/src/token-account.ts
\* Guards: typescript/packages/auth-web/src/session-record.ts
\* Guards: rust/crates/baukit-auth/src/browser_session/store/erased_sessions.rs
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `\/ t = o)` -> `\/ t.iat = o.iat)` with ErasedPartitionOwner_unnamed_session_fixed
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `(t.iat > o.iat` -> `(t.iat # o.iat` with ErasedPartitionOwner_unnamed_session_fixed
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `Matches(p, o, t) == ~ComparesTime \/` -> `Matches(p, o, t) == FALSE /\`
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `TokensNameSession => t.sid = o.sid` -> `TRUE`
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `ReportHolds(o, t) == t.iat >= o.iat` -> `ReportHolds(o, t) == TRUE`
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `refused' = IF StoresReports THEN refused ELSE` -> `refused' =`
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `~MemoryYields /\` -> `TRUE /\`
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `(IsOwnConfirmation(p, o, t) \/` -> `(`
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `mine' = Without(memory, erased)` -> `mine' = memory`
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `IF StoresAtCall THEN` -> `IF FALSE THEN`
\* Mutant: models/ErasedPartitionOwner/ErasedPartitionOwner.tla: `IF RenewalNamesErasure` -> `IF FALSE`
\* Omits: typescript/packages/data-contracts/src/scoped-lifecycle.ts::purgeSignedOutPartitions (deletes by time without use, not by a refused token)
\* Synced: c86a439c496dbbdd853d9a353747b10d490397a4
(* One account on one device. It signs in several times, the server erases its
   profile and a later sign-in gets a new one. The registry keeps, per local
   partition, the token that confirmed its profile, and a refused token that
   names the open profile. The app can end at any time, and then it knows no
   profile. It remembers the tokens that it confirmed profiles with, and a
   second tab confirms them too. Answers arrive in any order. The clock counts whole
   seconds, as `iat` and `auth_time` do. See README.md for the mapping. *)
EXTENDS Naturals, FiniteSets, Sequences

CONSTANTS
    MaxTime,
    MaxSessions,
    MaxTokens,
    OldSessionsRenew,  \* a session can still renew after a newer sign-in
    TokensNameSession, \* tokens carry `sid`
    ComparesTime,      \* the registry compares the tokens before it erases
    StoresReports,     \* the registry keeps the report about an open profile
    StoresAtCall,      \* a report is stored when it arrives, not after the running transition
    RenewalNamesErasure, \* a refused renewal says that the profile is erased
    MemoryYields       \* the token in memory replaces the registry's only when its second is later

ASSUME {OldSessionsRenew, TokensNameSession, ComparesTime, StoresReports, StoresAtCall,
        RenewalNamesErasure, MemoryYields} \subseteq BOOLEAN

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
    mine,       \* profile -> the last token this start of the app confirmed it with, or NoToken
    open,       \* the answer that opened the selected partition, or Nothing
    refused,    \* profile -> the refused token kept until its partition closes
    reported,   \* the same, never forgotten before the partition is judged
    badErase,   \* a partition of the live profile was erased
    missed,     \* a refused token that proves the erasure erased nothing
    leftBehind, \* a partition outlived a close or a start although its report held
    overruled   \* a report erased a partition that a newer token had confirmed

vars == <<now, signedInAt, tokens, live, created, erasedAt, confirms, refusals,
          owner, mine, open, refused, reported, badErase, missed, leftBehind, overruled>>
server == <<now, signedInAt, tokens, live, created, erasedAt>>
device == <<owner, mine, open, refused, reported, badErase, missed, leftBehind, overruled>>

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
    /\ mine = NoTokens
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

Without(memory, erased) == [p \in Profiles |-> IF p \in erased THEN NoToken ELSE memory[p]]

\* No partition is open here, so each report ends with its partition or is taken back.
Judge(owners, memory, erased) ==
    /\ owner' = Without(owners, erased)
    /\ mine' = Without(memory, erased)
    /\ refused' = NoTokens
    /\ reported' = NoTokens
    /\ badErase' = (badErase \/ live \in erased)
    /\ leftBehind' = (leftBehind \/ \E p \in Profiles \ erased :
           reported[p] # NoToken /\ owners[p] # NoToken /\ reported[p].iat >= owners[p].iat)

Overrules(erased, owners) ==
    \E p \in erased : reported[p] # NoToken /\ reported[p].iat < owners[p].iat

Confirmed(owners, c) ==
    IF owners[c.profile].iat > c.token.iat THEN owners ELSE [owners EXCEPT ![c.profile] = c.token]

\* The registry may have missed a confirmation of this start of the app.
WithMissed(owners, memory) ==
    [p \in Profiles |->
        IF owners[p] # NoToken /\ memory[p] # NoToken /\
           (memory[p].iat > owners[p].iat \/ (~MemoryYields /\ memory[p].iat = owners[p].iat))
          THEN memory[p]
          ELSE owners[p]]

TakeConfirm(c) ==
    LET memory == Confirmed(mine, c)
        confirmed == WithMissed(Confirmed(owner, c), memory)
        erased == Due(refused, confirmed)
    IN /\ open = Nothing
       /\ confirms' = confirms \ {c}
       /\ Judge(confirmed, memory, erased)
       /\ overruled' = (overruled \/ Overrules(erased, confirmed))
       /\ open' = IF c.profile \in erased THEN Nothing ELSE c
       /\ UNCHANGED <<server, refusals, missed>>

\* A second tab opens the partition while no report waits.
TakeConfirmElsewhere(c) ==
    /\ refused = NoTokens
    /\ confirms' = confirms \ {c}
    /\ owner' = Confirmed(owner, c)
    /\ UNCHANGED <<server, refusals, mine, open, refused, reported, badErase, missed,
                   leftBehind, overruled>>

Close ==
    LET known == WithMissed(owner, mine)
        erased == Due(refused, known)
    IN /\ Judge(known, mine, erased)
       /\ overruled' = (overruled \/ Overrules(erased, known))
       /\ open' = Nothing
       /\ UNCHANGED <<server, confirms, refusals, missed>>

\* The app ends without closing the partition.
Restart ==
    /\ open' = Nothing
    /\ mine' = NoTokens
    /\ refused' = IF StoresReports THEN refused ELSE NoTokens
    /\ UNCHANGED <<server, confirms, refusals, owner, reported, badErase, missed,
                   leftBehind, overruled>>

SameSession(o, t) == TokensNameSession => t.sid = o.sid

IsOwnConfirmation(p, o, t) == t = mine[p] /\ t.iat = o.iat

\* The partitions that the refused token `t` proves to be of the erased profile.
Proven(t) ==
    {p \in Profiles : owner[p] # NoToken /\
        (t = owner[p] \/ IsOwnConfirmation(p, owner[p], t) \/
            (owner[p].sid = t.sid /\ owner[p].iat < t.iat))}

\* The last token of the last sign-in, whose cookie the browser holds.
LastToken ==
    CHOOSE t \in tokens :
        t.sid = Len(signedInAt) /\ \A u \in tokens : u.sid = t.sid => u.id <= t.id

\* The erasure ended the session of the cookie, so the backend issues no token. Without the reason the app sees
\* a sign-out, and nothing tells it of the erasure again.
\* trace: not observed (the registry sees only the refusal that follows, which TakeRefusal logs)
RefuseRenewal ==
    /\ signedInAt # <<>>
    /\ IsFenced(LastToken)
    /\ IF RenewalNamesErasure
         THEN /\ refusals' = refusals \cup {LastToken}
              /\ UNCHANGED missed
         ELSE /\ open = Nothing
              /\ missed' = (missed \/ Proven(LastToken) # {})
              /\ UNCHANGED refusals
    /\ UNCHANGED <<server, confirms, owner, mine, open, refused, reported, badErase,
                   leftBehind, overruled>>

\* Whether the refused token `t` erases partition `p`, whose recorded owner is `o`.
Matches(p, o, t) == ~ComparesTime \/
    (IsOwnConfirmation(p, o, t) \/ (SameSession(o, t) /\ (t.iat > o.iat \/ t = o)))

\* No profile is confirmed, so the report names only the account.
TakeRefusal(t) ==
    LET known == {p \in Profiles : owner[p] # NoToken}
        owners == WithMissed(owner, mine)
        reports == Due(refused, owners)
        erased == {p \in known : Matches(p, owners[p], t)} \cup reports
    IN /\ open = Nothing
       /\ refusals' = refusals \ {t}
       /\ Judge(owners, mine, erased)
       /\ overruled' = (overruled \/ Overrules(reports, owners))
       /\ missed' = (missed \/ ~(Proven(t) \subseteq erased))
       /\ UNCHANGED <<server, confirms, open>>

\* The refusal arrives while the partition closes or another transition runs, and the app ends before it can
\* erase anything.
EndBeforeRefusal(t) ==
    LET owners == WithMissed(owner, mine)
        due == {p \in Profiles : owner[p] # NoToken /\ Matches(p, owners[p], t)}
        Newest(held) == [p \in Profiles |->
            IF p \in due /\ (held[p] = NoToken \/ t.iat > held[p].iat) THEN t ELSE held[p]]
    IN /\ refusals' = refusals \ {t}
       /\ refused' = IF StoresAtCall THEN Newest(refused) ELSE refused
       /\ reported' = Newest(reported)
       /\ open' = Nothing
       /\ mine' = NoTokens
       /\ UNCHANGED <<server, confirms, owner, badErase, missed, leftBehind, overruled>>

\* The session that opened the partition is refused, so the report names its profile.
TakeNamedRefusal(t) ==
    LET p == open.profile
        isNews == t.iat >= owner[p].iat /\ (refused[p] = NoToken \/ t.iat > refused[p].iat)
    IN /\ open # Nothing
       /\ t.sid = open.token.sid
       /\ refusals' = refusals \ {t}
       /\ refused' = IF isNews THEN [refused EXCEPT ![p] = t] ELSE refused
       /\ reported' = IF isNews THEN [reported EXCEPT ![p] = t] ELSE reported
       /\ UNCHANGED <<server, confirms, owner, mine, open, badErase, missed, leftBehind, overruled>>

Next ==
    \/ Tick
    \/ SignIn
    \/ \E s \in 1..Len(signedInAt) : Renew(s)
    \/ \E t \in tokens : Ask(t)
    \/ EraseOnServer
    \/ RefuseRenewal
    \/ \E c \in confirms : TakeConfirm(c) \/ TakeConfirmElsewhere(c)
    \/ Close
    \/ Restart
    \/ \E t \in refusals : TakeRefusal(t) \/ TakeNamedRefusal(t) \/ EndBeforeRefusal(t)

Spec == Init /\ [][Next]_vars

KeepsLiveProfile == ~badErase
ErasesAfterRestart == ~missed
ErasesReportedProfile == ~leftBehind
KeepsNewerConfirmation == ~overruled
===============================================================================
