# M-23 PendingAction

An agent wants to write or send, and the user set its grant to "ask me first". The question is stored as a
pending action, and the user approves or rejects it on one of two devices. Meanwhile the agent repeats its
question, the user revokes the grant, connects the client again, changes the object or erases the account, and
the clock passes the expiry.

## The protocol

1. **Ask.** One fenced transaction stores the action with the grant, the version of the object and the payload. The
   same question of the same grant gets the action it already has. A new question closes an expired one first, and
   the older open one about the same object.
2. **Approve.** One fenced transaction takes its locks in this order: the subject lock of the account, the row of
   the action, the object, the row of the grant with `FOR SHARE`. It claims the action only when it is pending and
   not expired. It writes only when the object still has the version in the payload. Then it rechecks the
   grant, counts the write under the daily limit and commits. The statement that decides also drops the payload.
3. **Refused.** The transaction rolls back. A dead grant cancels the action in a second statement, which
   changes only a pending action. A reached limit leaves it pending, and so does an outdated object while the
   credential is alive.
4. **Send.** The transaction enqueues a job with the action id as its key. The job claims the send in a commit of its
   own, which works once per action. Then it checks again that the grant is alive, without a second count, and
   sends. A retry after a crash finds the claim of the lost worker and sends nothing.
5. **Revoke.** It changes the grant and no action. A reconnect makes a new grant id, so old actions stay dead.
6. **Purge.** It closes every pending action whose expiry has passed.

## What maps to what

| Model | Code |
|---|---|
| `Ask` | `PostgresPendingActionStore::ask`, before the handler answers 202 `approval_required` |
| `DirectCheck`, `DirectCommit` | a write of a grant that need not ask: the door, then the transaction that ends with `Caller::recheck` |
| `Approve` | `POST /pending-actions/{id}/approve` arrives, also as a retry after a lost answer |
| `Claim` | `ActionRunner::begin` with `begin_fenced_write`, then the row of the action with `FOR UPDATE`, and only then the clock |
| `Write` | the product's `ActionRunner::run_in`, and for an outdated object the check of the credential |
| `Recheck` | the recheck of the stored credential in `PostgresPendingActionStore::approve` |
| `Commit`, `Answer`, `Crash` | the commit, the answer, and a server that dies before or after the commit |
| `Cancel` | the second statement after a rollback |
| `ClaimSend` | `claim_approved_send`. `None` ends the job |
| `RunJob` | `recheck_approved_send` and the send, or `record_refused_send` without one |
| `FinishJob`, `JobCrash` | the job completes, or its worker dies and the queue runs the job again |
| `Reject` | `PostgresPendingActionStore::reject`, behind the same fence as the approval |
| `Revoke`, `Reconnect`, `ChangeAskFirst` | the methods of `ClientGrantService` |
| `EraseBegin`, `EraseCommit` | the erasure: subject lock and the product's rows, then the actions and the grants |

## Invariants

- `RunsAtMostOnce`: an action takes effect at most once, whatever the devices repeat.
- `NoRunWithoutApproval`: neither a rejected action nor a write of a grant that has to ask runs.
- `NoRunAfterRevoke`: no approval commits and no job sends after the revoke of the grant that asked.
- `NoRunAfterExpiry`: no approval gets the claim after the expiry. A transaction that has the claim may commit later.
- `NoRunAfterErasure`, `NoActionAfterErasure`: nothing runs and no question is stored once the erasure started.
- `OutdatedRunsNothing`: an action runs only on the version of the object that its payload names.
- `CancelledForCause`: only a dead grant, the expiry or a newer question about the same object cancels, so a reached
  limit leaves the action pending.
- `DecisionStays`: nothing overwrites a run or a rejection.
- `ApprovedSendIsNotLimited`: the limit cannot stop a send that it let through at the approval.
- `NotSentIsTrue`: the user reads "not sent" only for a mail that did not go out.
- `DecidedHasNoPayload`: a decided action has no payload.
- `NoDeadlock`: a device and a revoke never wait for each other.
- `PayloadGoes` (liveness): every stored payload is dropped at some time.

## Configs

The `_current` configs are rejected designs. `PendingAction.cfg` and `PendingAction_sends_fixed.cfg` are what the
code does.

| Config | Expect |
|---|---|
| `PendingAction.cfg` | pass, for actions that write |
| `PendingAction_sends_fixed.cfg` | pass, the same for actions that send |
| `PendingAction_check_first_locked_fixed.cfg` | pass: the recheck may come before the claim when it keeps the row locked. One action, and no daily limit |
| `PendingAction_payload_fixed.cfg` | pass, `PayloadGoes` |
| `PendingAction_check_at_door_current.cfg` | violation of `NoRunAfterRevoke`: the grant is read before the claim and not locked |
| `PendingAction_claim_any_state_current.cfg` | violation of `RunsAtMostOnce`: the claim has no state condition |
| `PendingAction_claim_rejected_current.cfg` | violation of `NoRunWithoutApproval`: the same claim takes a rejected action |
| `PendingAction_no_second_fence_current.cfg` | violation of `NoRunWithoutApproval`: the recheck does not look at "ask me first" |
| `PendingAction_early_clock_current.cfg` | violation of `NoRunAfterExpiry`: the request reads the clock before it waits for the subject lock |
| `PendingAction_unfenced_approve_current.cfg` | violation of `NoRunAfterErasure` |
| `PendingAction_unfenced_ask_current.cfg` | violation of `NoActionAfterErasure` |
| `PendingAction_early_version_current.cfg` | violation of `OutdatedRunsNothing`: the version is compared without a lock on the object |
| `PendingAction_limit_cancels_current.cfg` | violation of `CancelledForCause` |
| `PendingAction_blind_cancel_current.cfg` | violation of `DecisionStays`: the second statement has no state condition |
| `PendingAction_job_unchecked_current.cfg` | violation of `NoRunAfterRevoke`: the job does not check the grant |
| `PendingAction_job_counts_again_current.cfg` | violation of `ApprovedSendIsNotLimited`: the job's recheck counts a second write |
| `PendingAction_send_unclaimed_current.cfg` | violation of `RunsAtMostOnce`: the worker dies after the send, and the retry sends again |
| `PendingAction_refusal_after_send_current.cfg` | violation of `NotSentIsTrue`: the worker dies after the send, the user revokes, and the refused retry records "not sent" |
| `PendingAction_late_drop_current.cfg` | violation of `DecidedHasNoPayload`: the payload goes after the commit |
| `PendingAction_revoke_cancels_current.cfg` | violation of `NoDeadlock`: the revoke also updates the actions |
| `PendingAction_send_in_transaction_current.cfg` | violation of `RunsAtMostOnce`: a crash after the send rolls the claim back |
| `PendingAction_no_purge_current.cfg` | violation of `PayloadGoes`: only the next question closes an expired action |

`residual/*.cfg` are probes. TLC refuses each one, which shows that the model reaches that state, for example a
revoke between claim and recheck, or a retry after the commit.

## Limits

- The expiry of a grant and the loss of a permission are in `GrantRevoke`. Here a grant ends by its revoke.
- The model does not check that only a session can approve. A route test has to.
- The most open actions per grant, the audit entry and the text on the screen are left out.
- There is one object and one account, and an action names one kind of work.
- The erasure never fails, and nobody signs up again after it.
- A worker that dies between its claim and its send loses the send, and nobody records that. `ApprovedSendIsNotLimited`
  says only that the limit is not the reason.
- `repeat_approved_send` is left out. It sends again and leaves it to the provider to drop the second mail.
- The model lets the agent repeat a question that the user rejected. The code refuses that for 24 hours.
- The job carries its own copy of what it sends. The model does not follow that copy.

## Trace validation

`pending_action_trace_matches_the_model` in `baukit-auth` asks, approves, rejects and sends in a seeded random order
against PostgreSQL. The user also revokes, reconnects, edits and waits between the claim and the recheck of an
approval. The trace has one device. `pending_actions.rs` in the same crate runs two approvals of one action at once.

| Golden | Verdict |
|---|---|
| `approve_twice_runs_once.ndjson` | accepted. The second approval ends at its claim |
| `approved_send_after_the_limit.ndjson` | accepted. The job sends although the limit of the day is reached |
| `crash_after_the_send_sends_once.ndjson` | accepted. The retry finds the claim and ends the job |
| `revoke_during_the_approval.ndjson` | accepted. The recheck refuses and the action is cancelled, and the new grant asks again |
| `second_run_rejected_at_9.ndjson` | rejected at the second claim |
| `write_after_revoke_rejected_at_6.ndjson` | rejected at the recheck |
| `outdated_write_rejected_at_5.ndjson` | rejected at the write |
| `expired_claim_rejected_at_4.ndjson` | rejected at the claim |
| `send_after_revoke_rejected_at_10.ndjson` | rejected at the send |
| `second_send_rejected_at_11.ndjson` | rejected at the second claim after a crash |
| `unapproved_write_rejected_at_4.ndjson` | rejected at a write that nobody approved, after the user set "ask me first" |
