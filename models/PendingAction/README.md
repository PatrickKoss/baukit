# M-21 PendingAction

An agent wants to write or send, and the user set its grant to "ask me first". The question is stored as a
pending action, and the user approves or rejects it on one of two devices. Meanwhile the agent repeats its
question, the user revokes the grant, connects the client again, changes the object or erases the account, and
the clock passes the expiry. This model was written before its code.

## The protocol

1. **Ask.** One fenced transaction stores the action with the grant, the version of the object and the payload. The
   same question of the same grant gets the action it already has. A new question closes an expired one first.
2. **Approve.** One fenced transaction takes its locks in this order: the subject lock of the account, the row of
   the action, the object, the row of the grant with `FOR SHARE`. It claims the action only when it is pending and
   not expired. It writes only when the object still has the version in the payload. Then it rechecks the
   grant, counts the write under the daily limit and commits. The statement that decides also drops the payload.
3. **Refused.** The transaction rolls back. A dead grant cancels the action in a second statement, which
   changes only a pending action. A reached limit or an outdated object leaves it pending.
4. **Send.** The transaction enqueues a job with the action id as its key. The job checks again that the grant is
   alive, and does not count a second write.
5. **Revoke.** It changes the grant and no action. A reconnect makes a new grant id, so old actions stay dead.
6. **Purge.** It closes every pending action whose expiry has passed.

## What maps to what

| Model | Code |
|---|---|
| `Ask` | the handler that answers 202 `approval_required` |
| `DirectCheck`, `DirectCommit` | a write of a grant that need not ask: the door, then the transaction that ends with `Caller::recheck` |
| `Approve` | `POST /pending-actions/{id}/approve` arrives, also as a retry after a lost answer |
| `Claim` | `begin_fenced_write`, then `UPDATE ... WHERE state = 'pending' AND expires_at > now` |
| `Write` | the product's `ActionRunner::run_in` |
| `Recheck` | `recheck_credential` |
| `Commit`, `Answer`, `Crash` | the commit, the answer, and a server that dies before or after the commit |
| `Cancel` | the second statement after a rollback |
| `RunJob` | the job of an approved send. `SendOnce` models how a job sends at most once |
| `Revoke`, `Reconnect`, `ChangeAskFirst` | the methods of `ClientGrantService` |
| `EraseBegin`, `EraseCommit` | the erasure: subject lock and the product's rows, then the actions and the grants |

## Invariants

- `RunsAtMostOnce`: an action takes effect at most once, whatever the devices repeat.
- `NoRunWithoutApproval`: neither a rejected action nor a write of a grant that has to ask runs.
- `NoRunAfterRevoke`: no approval commits and no job sends after the revoke of the grant that asked.
- `NoRunAfterExpiry`: no approval gets the claim after the expiry. A transaction that has the claim may commit later.
- `NoRunAfterErasure`, `NoActionAfterErasure`: nothing runs and no question is stored once the erasure started.
- `OutdatedRunsNothing`: an action runs only on the version of the object that its payload names.
- `CancelledForCause`: only a dead grant or the expiry cancels, so a reached limit leaves the action pending.
- `DecisionStays`: nothing overwrites a run or a rejection.
- `ApprovedSendIsNotLimited`: the limit cannot stop a send that it let through at the approval.
- `DecidedHasNoPayload`: a decided action has no payload.
- `NoDeadlock`: a device and a revoke never wait for each other.
- `PayloadGoes` (liveness): every stored payload is dropped at some time.

## Configs

The `_current` configs are rejected designs, because the code does not exist yet.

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
- A crash of the job counts as "nothing was sent". `ApprovedSendIsNotLimited` says only that the limit is not the reason.
- The job carries its own copy of what it sends. The model does not follow that copy.
