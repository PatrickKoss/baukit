------------------------ MODULE DataSubjectOperation ------------------------
\* M-22: one erasure operation, its job, the deletion of the login at the provider, and the purge.
\* Guards: rust/crates/baukit-data-subject/src/server/worker.rs
\* Guards: rust/crates/baukit-data-subject/src/server/store.rs
\* Guards: rust/crates/baukit-data-subject/migrations/0005_data_subject_cancelled_job.sql
\* Mutant: models/DataSubjectOperation/DataSubjectOperation.tla: `op' = IF op = "pending" THEN "failed" ELSE op` -> `op' = op`
\* Mutant: models/DataSubjectOperation/DataSubjectOperation.tla: `IF seen[w] = "completed" THEN "completed"` -> `IF TRUE THEN "completed"`
\* Synced: eee590400f83b8f9cbc7f69b6d4c83a72b6fa09e
(* Left out: exports, several subjects, restrictions, and the order of row locks. *)
EXTENDS Naturals

CONSTANTS
    Workers,
    MaxAttempts,
    MaxChecks,      \* finalization jobs without a result, a bound for the model checker
    Design

Designs == {"fixed", "failed_job_ignored", "cancelled_job_ignored", "sign_before_identity",
            "commit_without_lease", "no_deadline", "purge_pending"}
ASSUME Design \in Designs

VARIABLES
    op,         \* pending, completed, failed, purged
    records,    \* the product's records of the person: present, erased
    identity,   \* the deletion of the login: none, pending, completed, failed
    login,      \* whether the erasure has to delete a login
    late,       \* the identity deletion deadline has passed
    job,        \* [kind, status, attempt, expired]
    checks,     \* finalization jobs so far
    pc,         \* per worker: idle, claimed, working
    token,      \* per worker: the job kind and the attempt it holds
    seen        \* per worker: what its transaction read

vars == <<op, records, identity, login, late, job, checks, pc, token, seen>>

Queued(kind) == [kind |-> kind, status |-> "queued", attempt |-> 0, expired |-> FALSE]

Init ==
    /\ op = "pending"
    /\ records = "present"
    /\ identity = "none"
    /\ login \in BOOLEAN
    /\ late = FALSE
    /\ job = Queued("execute")
    /\ checks = 0
    /\ pc = [w \in Workers |-> "idle"]
    /\ token = [w \in Workers |-> <<"execute", 0, 0>>]
    /\ seen = [w \in Workers |-> "none"]

\* The trigger data_subject_job_failed, in the transaction that ends the job.
EndJob(status) ==
    /\ job' = [job EXCEPT !.status = status]
    /\ IF Design = "failed_job_ignored" \/ (Design = "cancelled_job_ignored" /\ status = "cancelled")
       THEN op' = op
       ELSE op' = IF op = "pending" THEN "failed" ELSE op

Claim(w) ==
    /\ pc[w] = "idle"
    /\ job.status = "queued" \/ (job.status = "running" /\ job.expired)
    /\ job.attempt < MaxAttempts
    /\ job' = [job EXCEPT !.status = "running", !.attempt = @ + 1, !.expired = FALSE]
    /\ token' = [token EXCEPT ![w] = <<job.kind, checks, job.attempt + 1>>]
    /\ pc' = [pc EXCEPT ![w] = "claimed"]
    /\ UNCHANGED <<op, records, identity, login, late, checks, seen>>

LeaseExpires ==
    /\ job.status = "running" /\ ~job.expired
    /\ job' = [job EXCEPT !.expired = TRUE]
    /\ UNCHANGED <<op, records, identity, login, late, checks, pc, token, seen>>

\* A claim that finds the last attempt expired ends the job.
EndExpiredJob ==
    /\ job.status = "running" /\ job.expired /\ job.attempt = MaxAttempts
    /\ EndJob("failed")
    /\ UNCHANGED <<records, identity, login, late, checks, pc, token, seen>>

Holds(w) ==
    /\ job.status = "running" /\ ~job.expired
    /\ token[w] = <<job.kind, checks, job.attempt>>

\* The transaction checks the lease, waits for the other attempt and reads the operation.
\* trace: not observed (the read runs inside the transaction of the handler, which logs only its commit)
Begin(w) ==
    /\ pc[w] = "claimed"
    /\ Holds(w)
    /\ \A other \in Workers : pc[other] # "working"
    /\ seen' = [seen EXCEPT ![w] =
                    IF op # "pending" THEN "ended"
                    ELSE IF identity = "failed" \/ (late /\ Design # "no_deadline") THEN "failed"
                    ELSE identity]
    /\ pc' = [pc EXCEPT ![w] = "working"]
    /\ UNCHANGED <<op, records, identity, login, late, job, checks, token>>

\* Local erasure, the provider's job and the next check commit with the end of this job.
CommitExecute(w) ==
    /\ token[w][1] = "execute"
    /\ records' = "erased"
    /\ identity' = IF login THEN "pending" ELSE identity
    /\ op' = IF login /\ Design # "sign_before_identity" THEN op ELSE "completed"
    /\ job' = IF login THEN Queued("finalize") ELSE [job EXCEPT !.status = "done"]
    /\ checks' = IF login THEN 1 ELSE checks

CommitFinalize(w) ==
    /\ token[w][1] = "finalize"
    /\ UNCHANGED <<records, identity>>
    /\ IF seen[w] = "pending"
       THEN /\ op' = op
            /\ job' = Queued("finalize")
            /\ checks' = IF checks < MaxChecks THEN checks + 1 ELSE checks
       ELSE /\ op' = IF seen[w] = "completed" THEN "completed" ELSE "failed"
            /\ job' = [job EXCEPT !.status = "done"]
            /\ checks' = checks

Commit(w) ==
    /\ pc[w] = "working"
    /\ Holds(w) \/ Design = "commit_without_lease"
    /\ IF seen[w] = "ended"
       THEN /\ job' = [job EXCEPT !.status = "done"]
            /\ UNCHANGED <<op, records, identity, checks>>
       ELSE CommitExecute(w) \/ CommitFinalize(w)
    /\ pc' = [pc EXCEPT ![w] = "idle"]
    /\ UNCHANGED <<login, late, token, seen>>

\* The attempt fails and rolls back. Without its lease it changes nothing else.
Fail(w) ==
    /\ pc[w] # "idle"
    /\ pc' = [pc EXCEPT ![w] = "idle"]
    /\ IF ~Holds(w) THEN UNCHANGED <<op, job>>
       ELSE IF job.attempt < MaxAttempts
       THEN job' = [job EXCEPT !.status = "queued"] /\ UNCHANGED op
       ELSE EndJob("failed")
    /\ UNCHANGED <<records, identity, login, late, checks, token, seen>>

Cancel ==
    /\ job.status = "queued"
    /\ EndJob("cancelled")
    /\ UNCHANGED <<records, identity, login, late, checks, pc, token, seen>>

\* The identity deletion has its own job. It goes on after the operation ended.
Provider(result) ==
    /\ identity = "pending"
    /\ identity' = result
    /\ UNCHANGED <<op, records, login, late, job, checks, pc, token, seen>>

DeadlinePasses ==
    /\ identity # "none" /\ ~late
    /\ late' = TRUE
    /\ UNCHANGED <<op, records, identity, login, job, checks, pc, token, seen>>

\* It deletes the operation and its jobs.
Purge ==
    /\ op \in {"completed", "failed"} \/ (Design = "purge_pending" /\ op = "pending")
    /\ op' = "purged"
    /\ job' = [job EXCEPT !.status = "deleted"]
    /\ UNCHANGED <<records, identity, login, late, checks, pc, token, seen>>

Next ==
    \/ LeaseExpires
    \/ EndExpiredJob
    \/ Cancel
    \/ DeadlinePasses
    \/ Purge
    \/ \E result \in {"completed", "failed"} : Provider(result)
    \/ \E w \in Workers : Claim(w) \/ Begin(w) \/ Commit(w) \/ Fail(w)

Spec == Init /\ [][Next]_vars
FairSpec ==
    /\ Spec
    /\ WF_vars(EndExpiredJob)
    /\ WF_vars(DeadlinePasses)
    /\ WF_vars(\E w \in Workers : Claim(w))
    /\ \A w \in Workers : WF_vars(Begin(w)) /\ SF_vars(Commit(w)) /\ WF_vars(~Holds(w) /\ Fail(w))

CompletedMeansErased ==
    op = "completed" => records = "erased" /\ (login => identity = "completed")

\* Nothing else ends an operation, so without a job it stays pending for ever.
PendingHasJob == op = "pending" => job.status \in {"queued", "running"}

EndIsFinal ==
    [][/\ op \in {"completed", "failed"} => op' \in {op, "purged"}
       /\ op = "purged" => op' = "purged"
       /\ op = "pending" => op' # "purged"]_op

EveryOperationEnds == <>(op # "pending")
=============================================================================
