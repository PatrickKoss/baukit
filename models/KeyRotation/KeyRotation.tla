----------------------------- MODULE KeyRotation -----------------------------
\* M-09: the data keys of one ring, rotated in PostgreSQL by any instance.
\* Guards: rust/crates/baukit-credential-vault/src/managed/keys.rs
\* Guards: rust/crates/baukit-credential-vault/src/managed/rotation.rs
\* Guards: rust/crates/baukit-credential-vault/src/managed/postgres.rs
\* Guards: rust/crates/baukit-credential-vault/migrations/0001_baukit_data_keys.sql
\* Mutant: models/KeyRotation/KeyRotation.tla: `![Active] = "retiring", ![plan.key] = "active"` -> `![plan.key] = "active"` with KeyRotation_cache_only_fixed
\* Omits: rust/crates/baukit-credential-vault/src/managed/postgres.rs::rewrap (wrapping by the root key changes neither the version nor the state of a key)
\* Synced: 2517bb44a6ea91477e93322bdf16c1e1b4dedffb
(* One key ring, instances that cache its keys, a rotation loop that any
   instance runs under the ring's row lock, writers that pause between
   choosing a key and storing a row. See README.md for the transactions an
   implementation must use. *)
EXTENDS Naturals

CONSTANTS
    Instances,
    Rows,
    MaxVersion,
    ForeignKey,           \* rows reference their key, ON DELETE RESTRICT
    WaitBeforeActivation, \* a key stays prepared for the wait of K2
    RefreshKeepsUp,       \* every cache refreshes within each wait
    MissReadsDatabase     \* a cache miss reads the key table

ASSUME
    /\ MaxVersion \in Nat \ {0}
    /\ {ForeignKey, WaitBeforeActivation, RefreshKeepsUp, MissReadsDatabase}
        \subseteq BOOLEAN

None == 0
NoInstance == "none"
Versions == 1..MaxVersion
KeyStates == {"absent", "prepared", "active", "retiring", "deleted"}
Operations == {"idle", "prepare", "activate", "reseal", "delete"}

VARIABLES
    keyState,  \* version -> state of its key row
    waited,    \* version -> the wait of its current state has passed
    requested, \* key_rings.rotation_requested
    rowKey,    \* row -> version its secret is sealed with, None without a row
    cache,     \* instance -> keys it holds and the one it seals with
    chosen,    \* instance -> version its paused writer will store, or None
    lockedBy,  \* instance whose transaction holds the ring's row lock
    plan       \* what that transaction decided to do

keys == <<keyState, waited, requested>>
loop == <<lockedBy, plan>>
vars == <<keyState, waited, requested, rowKey, cache, chosen, lockedBy, plan>>

Exists(k) == keyState[k] \in {"prepared", "active", "retiring"}
Existing == {k \in Versions : Exists(k)}
Active == CHOOSE k \in Versions : keyState[k] = "active"
Newest == CHOOSE k \in Existing : \A other \in Existing : other <= k
IsPrepared(k) == keyState[k] = "prepared"
Referenced(k) == \E r \in Rows : rowKey[r] = k

\* What one SELECT on the key table returns.
Snapshot == [known |-> Existing, active |-> Active]

IdlePlan == [op |-> "idle", key |-> None]

TypeOK ==
    /\ keyState \in [Versions -> KeyStates]
    /\ waited \in [Versions -> BOOLEAN]
    /\ requested \in BOOLEAN
    /\ rowKey \in [Rows -> {None} \cup Versions]
    /\ cache \in [Instances -> [known : SUBSET Versions, active : Versions]]
    /\ chosen \in [Instances -> {None} \cup Versions]
    /\ lockedBy \in {NoInstance} \cup Instances
    /\ plan \in [op : Operations, key : {None} \cup Versions]

Init ==
    /\ keyState = [k \in Versions |-> IF k = 1 THEN "active" ELSE "absent"]
    /\ waited = [k \in Versions |-> FALSE]
    /\ requested = FALSE
    /\ rowKey = [r \in Rows |-> None]
    /\ cache = [i \in Instances |-> [known |-> {1}, active |-> 1]]
    /\ chosen = [i \in Instances |-> None]
    /\ lockedBy = NoInstance
    /\ plan = IdlePlan

(* Instances *)

Refresh(i) ==
    /\ cache[i] # Snapshot
    /\ cache' = [cache EXCEPT ![i] = Snapshot]
    /\ UNCHANGED <<keys, rowKey, chosen, loop>>

\* A writer picks the key its instance believes is active, then pauses.
\* trace: not observed (sealing happens inside the writer, and StoreRow logs the key it chose)
ChooseKey(i) ==
    /\ chosen[i] = None
    /\ chosen' = [chosen EXCEPT ![i] = cache[i].active]
    /\ UNCHANGED <<keys, rowKey, cache, loop>>

\* INSERT or UPDATE of a sealed row. The foreign key refuses a key that is
\* gone, and the writer starts over.
StoreRow(i, r) ==
    /\ chosen[i] # None
    /\ rowKey' = IF ForeignKey /\ ~Exists(chosen[i])
                 THEN rowKey
                 ELSE [rowKey EXCEPT ![r] = chosen[i]]
    /\ chosen' = [chosen EXCEPT ![i] = None]
    /\ UNCHANGED <<keys, cache, loop>>

\* The process dies and starts again: PostgreSQL rolls its transaction back,
\* its writer is gone, and it loads its cache at startup.
Crash(i) ==
    /\ cache' = [cache EXCEPT ![i] = Snapshot]
    /\ chosen' = [chosen EXCEPT ![i] = None]
    /\ IF lockedBy = i
       THEN lockedBy' = NoInstance /\ plan' = IdlePlan
       ELSE UNCHANGED loop
    /\ UNCHANGED <<keys, rowKey>>

(* Rotation *)

\* The schedule finds the active key too old. A key on its way answers that.
\* trace: not observed (the commit that prepares the key also finds that it is due)
ScheduleRotation ==
    /\ lockedBy = NoInstance
    /\ ~requested
    /\ Newest = Active
    /\ Newest < MaxVersion
    /\ requested' = TRUE
    /\ UNCHANGED <<keyState, waited, rowKey, cache, chosen, loop>>

\* POST /admin/keys/rotate. The code refuses it while a key is prepared. The model
\* allows it then too, and it asks for a key newer than the prepared one.
RequestRotation ==
    /\ lockedBy = NoInstance
    /\ ~requested
    /\ Newest < MaxVersion
    /\ requested' = TRUE
    /\ UNCHANGED <<keyState, waited, rowKey, cache, chosen, loop>>

\* Enough time passed since the key entered its state: 5 minutes for a
\* prepared key, 24 hours for a retiring one. Only RefreshKeepsUp ties that to
\* the caches. Without it an instance may miss every refresh in between.
\* trace: not observed (time has no emission point)
PassWait(k) ==
    /\ keyState[k] \in {"prepared", "retiring"}
    /\ ~waited[k]
    /\ RefreshKeepsUp => \A i \in Instances : cache[i] = Snapshot
    /\ waited' = [waited EXCEPT ![k] = TRUE]
    /\ UNCHANGED <<keyState, requested, rowKey, cache, chosen, loop>>

CanPrepare(k) ==
    /\ requested
    /\ ~ \E other \in Versions : IsPrepared(other)
    /\ k = Newest + 1

CanActivate(k) == IsPrepared(k) /\ (WaitBeforeActivation => waited[k])

CanReseal(k) == k = Active /\ \E r \in Rows : rowKey[r] \in 1..(k - 1)

CanDelete(k) == keyState[k] = "retiring" /\ waited[k] /\ ~Referenced(k)

Allowed(op, k) ==
    \/ op = "prepare" /\ CanPrepare(k)
    \/ op = "activate" /\ CanActivate(k)
    \/ op = "reseal" /\ CanReseal(k)
    \/ op = "delete" /\ CanDelete(k)

\* A loop locks the ring's row and reads what to do next. Writers do not take
\* this lock, so rows may change until the commit.
\* trace: not observed (a step logs only its commit)
BeginStep(i) ==
    /\ lockedBy = NoInstance
    /\ \E op \in Operations, k \in Versions :
        /\ Allowed(op, k)
        /\ plan' = [op |-> op, key |-> k]
    /\ lockedBy' = i
    /\ UNCHANGED <<keys, rowKey, cache, chosen>>

EndTransaction == lockedBy' = NoInstance /\ plan' = IdlePlan

CommitPrepare(i) ==
    /\ lockedBy = i /\ plan.op = "prepare"
    /\ keyState' = [keyState EXCEPT ![plan.key] = "prepared"]
    /\ requested' = FALSE
    /\ EndTransaction
    /\ UNCHANGED <<waited, rowKey, cache, chosen>>

\* Both updates commit together.
CommitActivate(i) ==
    /\ lockedBy = i /\ plan.op = "activate"
    /\ keyState' = [keyState EXCEPT ![Active] = "retiring", ![plan.key] = "active"]
    /\ waited' = [waited EXCEPT ![plan.key] = FALSE]
    /\ EndTransaction
    /\ UNCHANGED <<requested, rowKey, cache, chosen>>

\* One batch: the model's batch is one row, so a crash can fall between rows.
CommitReseal(i) ==
    /\ lockedBy = i /\ plan.op = "reseal"
    /\ \/ \E r \in Rows :
            /\ rowKey[r] \in 1..(plan.key - 1)
            /\ rowKey' = [rowKey EXCEPT ![r] = plan.key]
       \/ /\ ~ \E r \in Rows : rowKey[r] \in 1..(plan.key - 1)
          /\ UNCHANGED rowKey
    /\ EndTransaction
    /\ UNCHANGED <<keys, cache, chosen>>

\* The foreign key refuses the delete when a paused writer stored a row after
\* BeginStep looked.
CommitDelete(i) ==
    /\ lockedBy = i /\ plan.op = "delete"
    /\ keyState' = IF ForeignKey /\ Referenced(plan.key)
                   THEN keyState
                   ELSE [keyState EXCEPT ![plan.key] = "deleted"]
    /\ EndTransaction
    /\ UNCHANGED <<waited, requested, rowKey, cache, chosen>>

CommitStep(i) ==
    \/ CommitPrepare(i)
    \/ CommitActivate(i)
    \/ CommitReseal(i)
    \/ CommitDelete(i)

Next ==
    \/ ScheduleRotation
    \/ RequestRotation
    \/ \E k \in Versions : PassWait(k)
    \/ \E i \in Instances :
        \/ Refresh(i)
        \/ ChooseKey(i)
        \/ \E r \in Rows : StoreRow(i, r)
        \/ Crash(i)
        \/ BeginStep(i)
        \/ CommitPrepare(i)
        \/ CommitActivate(i)
        \/ CommitReseal(i)
        \/ CommitDelete(i)

\* Nothing is assumed about writers, requests and crashes, except that the
\* loops do not crash in every transaction they begin.
Fairness ==
    /\ \A i \in Instances : WF_vars(Refresh(i))
    /\ \A k \in Versions : WF_vars(PassWait(k))
    /\ WF_vars(\E i \in Instances : BeginStep(i))
    /\ SF_vars(\E i \in Instances : CommitStep(i))

Spec == Init /\ [][Next]_vars
FairSpec == Spec /\ Fairness

(* Safety *)

\* Every stored row can be opened by a key that still exists.
EveryRowHasItsKey == \A r \in Rows : rowKey[r] # None => Exists(rowKey[r])

OneActiveKey ==
    \A a, b \in Versions : keyState[a] = "active" /\ keyState[b] = "active" => a = b

SomeKeyIsActive == \E k \in Versions : keyState[k] = "active"

CanLoad(i, k) == k \in cache[i].known \/ (MissReadsDatabase /\ Exists(k))

\* Every instance, however old its cache, can load the key of every row.
EveryInstanceOpensEveryRow ==
    \A i \in Instances, r \in Rows : rowKey[r] # None => CanLoad(i, rowKey[r])

\* No instance needs the database to open what the active key seals. Opening a
\* sealed row does not need this. A lookup by keyed hash does.
ActiveKeyInEveryCache == \A i \in Instances : Active \in cache[i].known

(* Liveness *)

\* A request ends with a key made after it in use.
RequestActivatesNewKey ==
    \A k \in Versions : (requested /\ Newest = k) ~> (Active > k)

\* A replaced key goes away.
RetiringKeyIsDeleted ==
    \A k \in Versions : (keyState[k] = "retiring") ~> (keyState[k] = "deleted")

PreparedKeyIsActivated ==
    \A k \in Versions : IsPrepared(k) ~> (keyState[k] = "active")

=============================================================================
