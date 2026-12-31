# M-13 CreditSpend

One paid piece of work, the attempts that ask for it, and the credit holds in the hub. An answer of the hub
can get lost, a hold can expire, and a job queue can deliver a job twice.

## The protocol

1. Reserve under a key that belongs to this attempt. After a lost answer, send the same key again. A new
   attempt by the user takes a new key.
2. Write the job row and the reservation ID in one transaction. When the job exists already, or a quota
   stops it, release the hold.
3. Settle the reservation on the job row and run the job, in one of the two orders below. Every repeat of the
   settle sends the same reservation ID and amount, which charges once.
4. When the hub says that the hold expired and the job has not run, drop the job. The next attempt starts
   again.

`Order` names what the worker does in step 3:

| `Order` | The worker | Consequence |
|---|---|---|
| `settle_first` | settles until the hub answers, and only then runs the job | no run is unpaid. An outage of the hub delays the job, and a job that fails for good is already paid, so its repeat has to be free |
| `run_first` | may run the job while the settle is open. It stores the result and the open settle in one transaction and repeats the settle until the hub answers | an outage delays only the charge. At most one run per hold can stay unpaid |

With `run_first`, a delivery that finds a stored result does not run the job again. It only settles. The job
row also keeps the answer of the settle, so a second delivery of a paid job needs no second settle.

A run that stops before that transaction has no result and is no `Run` in the model.

## Can the unpaid run be closed?

Not with `run_first`. The result is in the product's database and the charge is in the hub, so no transaction
covers both. Between them the hold can expire, and the hub answers the settle with
`ReservationExpired`. `traces/run_first_hold_expires_after_run.ndjson` is that case, and
`residual/RunFirstExpiry.cfg` finds it.

- A new reservation after the expiry does not close it. The wallet can be empty by then, and the user would
  pay for a request they did not make.
- A look at `expires_at` before the run makes the case rarer. It does not help when the hub stays away until
  the hold expires.
- `settle_first` closes it. A product that cannot afford one unpaid run takes that order.

`OneUnpaidRun` is therefore the limit that `run_first` guarantees.

## What maps to what

| Model | Code |
|---|---|
| `hold` | the hub's reservations by key, behind `/platform/v1/credits/reservations` |
| `Reserve` | `HubCredits::reserve`. A hold that is over answers `AlreadySettled`, `AlreadyReleased` or `ReservationExpired` |
| `Settle`, `Release` | `HubCredits::settle` and `HubCredits::release`. The release of an expired hold succeeds with the status `Expired` |
| `heard = FALSE` | the hub changed the hold and the client got `CreditsError::Unavailable` |
| `CreateJob`, `RejectJob` | the product's transaction that writes the job row |
| `Run`, `Redeliver`, `DropJob` | the product's worker and its queue. With `run_first`, `Run` is the transaction that stores the result |
| `paid` | with `settle_first`, what the worker knows in this delivery. With `run_first`, a column of the job row |
| `unpaidRuns` | runs per hold that happened while the hub had not settled it |
| `Expire` | the hub's sweep over old holds |

## Invariants

- `ChargedOnce`: at most one hold is charged for the work.
- `ChargedForWork`: only the hold of the job that exists is charged.
- `NoFreeRun`: work that ran is paid. Only `settle_first` keeps it.
- `OneUnpaidRun`: at most one run per hold happened while the hold was not settled.
- `FreeOnlyByExpiry`: the hold of work that ran is pending, settled or expired. Nobody released it.
- `RetryIsServed`: an attempt is not turned away because an earlier one gave its hold back.

## Configs

| Config | Expect |
|---|---|
| `CreditSpend.cfg` | pass, `settle_first` |
| `CreditSpend_run_first_fixed.cfg` | pass, `run_first` |
| `CreditSpend_shared_key_current.cfg` | violation of `RetryIsServed`: every attempt uses one key, so the retry gets the released hold back |
| `CreditSpend_run_unpaid_current.cfg` | violation of `NoFreeRun`: the worker runs the job although the settle failed |
| `CreditSpend_run_first_shared_key_current.cfg` | violation of `RetryIsServed`, as above |
| `CreditSpend_run_first_twice_current.cfg` | violation of `OneUnpaidRun`: a second delivery runs the job again although the settle is open |
| `residual/RunFirstExpiry.cfg` | violation of `NoRunLeftUnpaid`, not run in CI. Run it from this directory with `tlc2.TLC -deadlock -config residual/RunFirstExpiry.cfg CreditSpend.tla` |

`a_replayed_key_after_release_says_that_nothing_was_charged` in `platform/credits_tests.rs` of `baukit-suite` takes the
steps of the shared key: reserve, release, and a second reserve under the same key. The client refuses the
released hold with `AlreadyReleased`, so the job does not run on it. The hub stores the holds, so baukit has no table to
test here.

## Limits

- The amount is fixed. A product that settles the real usage has to run first, with the unpaid run above. It
  stores the amount with the result, because the hub refuses a repeat with another amount.
- With `run_first`, the model also allows the one run when the worker has already heard that the hold expired.
  A product drops the job instead.
- A job that fails for good is not modelled. If its hold is settled, a free repeat keeps the job row, and the
  trace shows `Redeliver` and `Run`. If the hold is pending, the product releases it. If a settle got no answer,
  the product repeats that settle first, because the hub may have charged.
- Other work of the same wallet and the balance itself are the hub's side.

## Trace validation

`credit_spend_trace.rs` in `baukit-suite` sends real `HubCredits` requests over HTTP to a hub stand-in. The
stand-in fails requests before they reach the ledger, traced as `unreached`, or after the ledger changed,
traced as `lost`. The product around the client is a small one in the test that follows the protocol above, once
in each order.

The `CreateJob` line names the `order`, and the trace spec checks the whole trace against it. `Settle` and
`Release` name their `attempt`, so a settle for an attempt that has no job is rejected.

| Golden | Verdict |
|---|---|
| `retry_after_failed_enqueue.ndjson` | accepted |
| `retry_replays_released_hold_rejected_at_4.ndjson` | rejected at the second reserve. Both attempts use one key, the client takes the released hold for a live one, and the job runs unpaid |
| `run_first_with_open_settle.ndjson` | accepted. The job runs after three settles without an answer, and a later delivery settles it |
| `run_first_paid_job_delivered_twice.ndjson` | accepted |
| `run_first_hold_expires_after_run.ndjson` | accepted. The run stays unpaid, and a later attempt does not run the job again |
| `run_first_second_unpaid_run_rejected_at_6.ndjson` | rejected at the second run |
| `settle_first_with_open_settle_rejected_at_6.ndjson` | rejected at the run. The steps are those of the accepted `run_first` trace |
| `settle_first_paid_job_delivered_twice_rejected_at_6.ndjson` | rejected at the second run, which has no settle of its own |
| `settle_in_place_of_release_rejected_at_5.ndjson` | rejected at the settle of an attempt that created no job |
