--------------------------- MODULE ArchiveHoldBack ---------------------------
\* M-25: a chain that the archive store refuses holds back only itself, and a store that is down ends a run early.
\* Guards: rust/crates/baukit-audit/src/archive_job/partial.rs
\* Guards: rust/crates/baukit-audit/src/archive_job/service.rs
\* Mutant: models/ArchiveHoldBack/ArchiveHoldBack.tla: `held' = held \cup {c}` -> `held' = held`
\* Mutant: models/ArchiveHoldBack/ArchiveHoldBack.tla: `inRow + 1 >= Limit` -> `FALSE`
\* Synced: 20900dfb00f5b156dcb42d55955623210ccbf6e7
(* The runs of the archive job over the chains that are due, the oldest first.
   See README.md. *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Chains,    \* 1 is the oldest
    Bad,       \* the chains for which the store always fails
    Limit,     \* failures in a row that end a run
    Attempts,  \* the runs of a day
    Design     \* "fixed", "stop_at_error" or "try_all"

ASSUME Bad \subseteq Chains
ASSUME Design \in {"fixed", "stop_at_error", "try_all"}

VARIABLES
    archived,
    held,     \* the chains that wait until the next day
    running,
    attempt,  \* the runs that ended today
    inRow,    \* the failures in a row of this run
    failures  \* all failures of this run

vars == <<archived, held, running, attempt, inRow, failures>>

Due == Chains \ (archived \cup held)
Oldest == CHOOSE c \in Due : \A other \in Due : c <= other

Init ==
    /\ archived = {}
    /\ held = {}
    /\ running = FALSE
    /\ attempt = 0
    /\ inRow = 0
    /\ failures = 0

Start ==
    /\ ~running
    /\ attempt < Attempts
    /\ running' = TRUE
    /\ inRow' = 0
    /\ failures' = 0
    /\ UNCHANGED <<archived, held, attempt>>

End ==
    /\ running' = FALSE
    /\ attempt' = attempt + 1

Archive ==
    /\ running
    /\ Due # {}
    /\ LET c == Oldest IN
        /\ c \notin Bad
        /\ archived' = archived \cup {c}
    /\ inRow' = 0
    /\ UNCHANGED <<held, running, attempt, failures>>

Fail ==
    /\ running
    /\ Due # {}
    /\ LET c == Oldest IN
        /\ c \in Bad
        /\ IF Design = "stop_at_error" THEN UNCHANGED held
           ELSE held' = held \cup {c}
    /\ inRow' = inRow + 1
    /\ failures' = failures + 1
    /\ IF Design = "stop_at_error" \/ (Design # "try_all" /\ inRow + 1 >= Limit)
       THEN End
       ELSE UNCHANGED <<running, attempt>>
    /\ UNCHANGED archived

NothingDue ==
    /\ running
    /\ Due = {}
    /\ End
    /\ UNCHANGED <<archived, held, inRow, failures>>

NextDay ==
    /\ ~running
    /\ attempt = Attempts
    /\ attempt' = 0
    /\ held' = {}
    /\ UNCHANGED <<archived, running, inRow, failures>>

Next == Start \/ Archive \/ Fail \/ NothingDue \/ NextDay

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* A store that is down costs the time of a few failures and not of one for each chain.
FewFailuresInARow == inRow <= Limit

GoodChainsLeave == \A c \in Chains \ Bad : <>(c \in archived)
=============================================================================
