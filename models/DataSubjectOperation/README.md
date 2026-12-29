# M-22 DataSubjectOperation

One erasure request of a person, the job that works on it, the deletion of the login at the identity
provider, and the purge of old operations.

## The protocol

1. The request writes the operation as `pending` and its job in one transaction.
2. The job erases the person's records. The same transaction ends the job. If the person has a login, it also
   writes the job that deletes the login and the first finalization check.
3. A check completes the operation and signs the receipt when the login is gone. It fails the operation when
   the provider refused for good or the deadline passed. Otherwise it writes the next check.
4. Every transaction of a worker checks its lease again before the commit.
5. A database trigger fails a `pending` operation when its job ends as `failed` or `cancelled`, in the
   transaction that ends the job.
6. The purge deletes only operations that have ended.

## What maps to what

| Model | Code |
|---|---|
| `op` | `data_subject_operations.status`. `purged` means that the row is gone |
| `job` | the row in `job_outbox` that works on the operation now, `execute` or `finalize` |
| `Begin`, `Commit` | the transaction of `DataSubjectHandler`. `seen` is what it read of the operation and the login |
| `EndJob` | the trigger of `0004_data_subject_expired_attempt.sql` and `0005_data_subject_cancelled_job.sql` |
| `EndExpiredJob` | a claim in `baukit-jobs` that finds the last attempt of a job expired |
| `Cancel` | `request_cancellation_by_key_in_transaction` for a job that waits |
| `identity` | `erasure_operations.state`. `none` also means a person without a login, whose row is completed at once |
| `Provider` | the identity deletion job of `baukit-erasure` |
| `late` | `identity_deletion_started_at` plus `identity_deletion_timeout` has passed |
| `Purge` | `purge_expired` of the store |

## Properties

- `CompletedMeansErased`: a completed operation, and so a signed receipt, means that the records and the login
  are gone.
- `PendingHasJob`: a pending operation has a job that can still end it.
- `EndIsFinal`: an operation that ended keeps its status until the purge, and nobody purges a pending one.
- `EveryOperationEnds`: no operation stays pending for ever. It needs fair workers and a deadline that passes.

## Configs

| Config | Expect |
|---|---|
| `DataSubjectOperation.cfg` | pass, two workers, two attempts, two checks |
| `DataSubjectOperation_liveness_fixed.cfg` | pass, `EveryOperationEnds` |
| `DataSubjectOperation_failed_job_ignored_current.cfg` | violation of `PendingHasJob`: the last attempt fails and the operation waits for ever |
| `DataSubjectOperation_cancelled_job_ignored_current.cfg` | violation of `PendingHasJob`: the trigger looks only at failed jobs |
| `DataSubjectOperation_sign_before_identity_current.cfg` | violation of `CompletedMeansErased`: the local part signs the receipt |
| `DataSubjectOperation_commit_without_lease_current.cfg` | violation of `EndIsFinal`: a worker that lost its lease writes over the end |
| `DataSubjectOperation_purge_pending_current.cfg` | violation of `EndIsFinal`: the purge goes by age alone |
| `DataSubjectOperation_no_deadline_current.cfg` | violation of `EveryOperationEnds`: the provider never answers |

## Limits

- An operation can fail although the person's data is gone. When the deadline passes before a check runs, the
  check reports `failed` even if the login was deleted by then. A new request completes.
- The model cancels only a job that waits. A running job sees the request for cancellation at its next lease
  renewal and then ends through the same trigger.
- `MaxChecks` bounds the counter of the checks, not their number. The last check repeats.
- Exports, several persons in one request and restrictions are not modelled. `ErasureSaga` covers the login
  deletion itself.

## Trace validation

`tests/server/operation_trace.rs` in `baukit-data-subject` drives the real job store, handler, provider handler and
purge on PostgreSQL with a seeded schedule. It logs one line per call with what the database holds afterwards.
It moves the lease and the deadline into the past instead of waiting for them. `Commit` stands for `Begin` and
`Commit` together, so the traces have no step of another worker in between. The tests in
`tests/server/ended_while_working.rs` cover those.

The golden traces are short schedules written by hand in the format of the test. Each rejected one shows a
fault that the model rules out:

| Golden | Verdict |
|---|---|
| `login_deleted_after_one_check.ndjson` | accepted |
| `receipt_before_login_is_deleted_rejected_at_5.ndjson` | rejected: the check completes the operation while the login still exists |
| `cancelled_job_ends_operation.ndjson` | accepted |
| `cancelled_job_leaves_operation_pending_rejected_at_2.ndjson` | rejected: the operation has no job left |
| `stale_attempt_changes_nothing.ndjson` | accepted |
| `stale_attempt_commits_rejected_at_5.ndjson` | rejected: the first worker commits after the second one took the job |
