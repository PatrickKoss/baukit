# M-10 SendOnce

Three workers evaluate the same owner, local date and notification kind. One of them may send.

## What maps to what

| Model | Code (`rust/crates/baukit-push/src`) |
|---|---|
| `held` | the row of `push_delivery_claims` for `(owner_id, local_date, kind)`, and its `claim_id` |
| `Claim` | `DeliveryClaimStore::claim`: `INSERT ... ON CONFLICT DO NOTHING` in `postgres.rs`, the map insert in `memory.rs` |
| `SendAccepted` | the provider took the message, or the worker cannot know whether it did; the claim stays |
| `SendRefused` | the provider certainly did not take the message |
| `Release(w, answered)` | `DeliveryClaimStore::release`: `DELETE ... AND claim_id = $4`. With `answered = FALSE` the worker got no answer and sends it again |
| `Crash` | the worker dies between claim and release, so the claim stays and nobody sends that day |
| `EndDay`, `Purge` | the date passed in every time zone, then `purge` deletes the row |

`Design = "current"` is the code before claims had a token: `release` deleted whatever claim the key had.

## Invariants

- `AtMostOnce`: the provider takes at most one message for the key.
- `SenderHoldsClaim`: while the day runs, a worker that may send holds the stored claim.

## Configs

| Config | Expect |
|---|---|
| `SendOnce.cfg` | pass |
| `SendOnce_current.cfg` | violation of `SenderHoldsClaim` |

`MaxClaims = 5` bounds the claims won in one run.

## Counterexample on the code before claim tokens

w1 claims the key and the provider refuses the message. w1 releases the claim, and the answer gets lost. w2
claims the free key and sends. w1 repeats its release, which deletes w2's claim. w3 claims the key and sends
the same notification again.

The model has no purge before the day ends, so a worker that stalls past the purge horizon and then sends is
outside it. It can still send only the one message its claim allows.

## Trace validation

`SendOnceTrace.tla` checks a trace of one key against the fixed design. Nothing is silent. `held` says whether
the key has a stored claim after the call, read back from the store.

The driver is `rust/crates/baukit-push/tests/send_once_trace.rs`. It runs seeded schedules of three workers
against `MemoryDeliveryClaimStore` and `PostgresDeliveryClaimStore`, with refused sends, crashes and releases
that lose their answer. Provider answers come from the seed; every claim, release and purge goes to the store.

Goldens in `traces/`: `stale_release_frees_newer_claim_rejected_at_6.ndjson` is the counterexample above,
which the code before claim tokens produced. `repeated_release_keeps_newer_claim.ndjson` is the same schedule
with today's `release`.
