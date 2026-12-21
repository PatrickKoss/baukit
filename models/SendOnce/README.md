# M-10 SendOnce

Three workers evaluate the same owner, local date and notification kind. One of them may send.
The owner's account may be erased while they work.

## What maps to what

| Model | Code (`rust/crates/baukit-push/src`) |
|---|---|
| `held` | the row of `push_delivery_claims` for `(owner_id, local_date, kind)`, and its `claim_id` |
| `Claim` | `DeliveryClaimStore::claim`: `INSERT ... ON CONFLICT DO NOTHING` in `postgres.rs`, the map insert in `memory.rs` |
| `SendAccepted` | the provider took the message, or the worker cannot know whether it did; the claim stays |
| `Record` | `PendingReceiptStore::record`: the worker stores the ticket of the accepted message |
| `ticket` | a row of `push_pending_receipts` with the owner's ID |
| `SendRefused` | the provider certainly did not take the message |
| `Release(w, answered)` | `DeliveryClaimStore::release`: `DELETE ... AND claim_id = $4`. With `answered = FALSE` the worker got no answer and sends it again |
| `Crash` | the worker dies between claim and release, so the claim stays and nobody sends that day |
| `EndDay`, `Purge` | the date passed in every time zone, then `purge` deletes the row |
| `Erase`, `erased` | one transaction with `erase_owner_push_devices`, `erase_owner_delivery_claims` and `erase_owner_pending_receipts`, or the cascade of the owner foreign keys |
| `MayRecord` | `record` stores a ticket only while the owner has the registered device, under the per-owner advisory lock that the erase functions take too |
| `ClaimGuard` | whether the claim store refuses an erased owner: `TRUE` with a foreign key from `owner_id` to the owner or with `with_device_check`, `FALSE` with neither |

`Design = "current"` is the code before claims had a token: `release` deleted whatever claim the key had.
`Erasure = "current"` is the code before `record` looked at the registered devices.

## Invariants

- `AtMostOnce`: the provider takes at most one message for the key.
- `SenderHoldsClaim`: while the day runs, a worker that may send holds the stored claim, unless the owner was erased.
- `NoTicketAfterErase`: an erased owner has no pending ticket, whatever a worker still finishes.
- `NoClaimAfterErase`: with a guard, an erased owner has no claim either.
- `AtMostOnceUnlessErased`: without a guard, a worker that still knows the erased owner can send once more.

## Configs

| Config | Expect |
|---|---|
| `SendOnce.cfg` | pass |
| `SendOnce_current.cfg` | violation of `SenderHoldsClaim` |
| `SendOnce_receipt_after_erase_current.cfg` | violation of `NoTicketAfterErase` |
| `SendOnce_unguarded_claim_fixed.cfg` | pass, `ClaimGuard = FALSE` without `NoClaimAfterErase` |
| `SendOnce_unguarded_claim_current.cfg` | violation of `NoClaimAfterErase` |

`MaxClaims = 5` bounds the claims won in one run.

## Counterexample on the code before claim tokens

w1 claims the key and the provider refuses the message. w1 releases the claim, and the answer gets lost. w2
claims the free key and sends. w1 repeats its release, which deletes w2's claim. w3 claims the key and sends
the same notification again.

## Counterexample on the code before the device check

w1 claims the key and sends. The account is erased, which deletes the claim. The provider's answer reaches w1,
and w1 stores the ticket with the owner's ID and device token. The row stays until the receipt purge a day later.

## Counterexample without a claim guard

w1 claims the key and sends. The account is erased, which deletes the claim. w2 listed the owner before the
erasure and claims now. The store has no foreign key to the owner and no device check, so it stores the claim,
and w2 sends the notification a second time.

## Limits

An erased owner does not register a device again here. In the code such a registration counts as a new account
and its sends store rows again. The model has no purge before the day ends, so a worker that stalls past the purge horizon and then sends is
outside it. It can still send only the one message its claim allows.

## Trace validation

`SendOnceTrace.tla` checks a trace of one key against the fixed design. Nothing is silent. `held` says whether
the key has a stored claim after the call and `ticket` whether the owner has a pending ticket, both read back
from the stores.

The driver is `rust/crates/baukit-push/tests/send_once_trace.rs`. It runs seeded schedules of three workers
against the memory and the PostgreSQL stores, with refused sends, crashes and releases that lose their answer.
Every second seed erases the owner, between a send and its `Record` when a message was accepted. Every fourth
seed uses the claim stores without the device check, which the trace states as `guarded`. Provider
answers come from the seed; every claim, ticket, release, erasure and purge goes to the stores.

Goldens in `traces/`: `stale_release_frees_newer_claim_rejected_at_6.ndjson` is the counterexample above,
which the code before claim tokens produced. `repeated_release_keeps_newer_claim.ndjson` is the same schedule
with today's `release`. `ticket_after_erase_rejected_at_4.ndjson` is a ticket stored after the
erasure, and `send_that_ends_after_erase_stores_nothing.ndjson` is the same schedule with the device check.
`guarded_claim_after_erase_rejected_at_4.ndjson` and `unguarded_claim_after_erase_is_stored.ndjson` are a claim
after the erasure with and without the device check.
