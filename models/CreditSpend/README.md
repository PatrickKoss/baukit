# M-13 CreditSpend

One paid piece of work, the attempts that ask for it, and the credit holds in the hub. An answer of the hub
can get lost, a hold can expire, and a job queue can deliver a job twice.

## The protocol

1. Reserve under a key that belongs to this attempt. After a lost answer, send the same key again. A new
   attempt by the user takes a new key.
2. Write the job row and the reservation ID in one transaction. When the job exists already, or a quota
   stops it, release the hold.
3. In the worker, settle the reservation on the job row until the hub answers, and only then run the job.
   Every delivery of the job settles the same reservation, which charges once.
4. When the hub says that the hold expired, drop the job. The next attempt starts again.

## What maps to what

| Model | Code |
|---|---|
| `hold` | the hub's reservations by key, behind `/platform/v1/credits/reservations` |
| `Reserve` | `HubCredits::reserve`. A hold that is over answers `AlreadySettled` or `ReservationExpired` |
| `Settle`, `Release` | `HubCredits::settle` and `HubCredits::release`. The release of an expired hold succeeds with the status `Expired` |
| `heard = FALSE` | the hub changed the hold and the client got `CreditsError::Unavailable` |
| `CreateJob`, `RejectJob` | the product's transaction that writes the job row |
| `Run`, `Redeliver`, `DropJob` | the product's worker and its queue |
| `Expire` | the hub's sweep over old holds |

## Invariants

- `ChargedOnce`: at most one hold is charged for the work.
- `ChargedForWork`: only the hold of the job that exists is charged.
- `NoFreeRun`: work that ran is paid.
- `RetryIsServed`: an attempt is not turned away because an earlier one gave its hold back.

## Configs

| Config | Expect |
|---|---|
| `CreditSpend.cfg` | pass |
| `CreditSpend_shared_key_current.cfg` | violation of `RetryIsServed`: every attempt uses one key, so the retry gets the released hold back |
| `CreditSpend_run_unpaid_current.cfg` | violation of `NoFreeRun`: the worker runs the job although the settle failed |

## Limits

- The amount is fixed. A product that settles the real usage after the job ran has a window in which the
  hold can expire, and then the work was free.
- Other work of the same wallet and the balance itself are the hub's side.

## Trace validation

`credit_spend_trace.rs` in `baukit-suite` sends real `HubCredits` requests over HTTP to a hub stand-in. The
stand-in fails requests before they reach the ledger, traced as `unreached`, or after the ledger changed,
traced as `lost`. The product around the client is a small one in the test that follows the protocol above.

| Golden | Verdict |
|---|---|
| `retry_after_failed_enqueue.ndjson` | accepted |
| `retry_replays_released_hold_rejected_at_4.ndjson` | rejected at the second reserve. Both attempts use one key, the client takes the released hold for a live one, and the job runs unpaid |
