# M-12 EntitlementReconcile

One subject's entitlement in a product. Reads answer from a cached row and pull from the hub when the row
is missing or too old. The hub sends an event for every change. Events come late, twice and out of order,
and a pull can be slower than an event. The hub can also have no entitlements for the subject. That answer
is free and carries no revision, so a revision cannot order it against a paid one. The product can erase the
subject while a pull is under way.

## What maps to what

| Model | Code |
|---|---|
| `hub` | the hub's entitlement and its revision |
| `active`, `Activity` | whether the hub has entitlements for the subject, or answers `NoEntitlements` |
| `cache` | the row in `PostgresEntitlementCache` (`postgres.rs`) or `InMemoryEntitlementCache` (`memory.rs`) |
| `CachedRead`, `Pull`, `Store` | `Entitlements::read`: answer from a live row, or pull and store |
| `Look`, `Ask` | the two halves of a pull: `retained`, then the hub's answer. `HubAccountPlan::refresh` does both with a live row too |
| `Answer` | `pull_checked` and `EntitlementSnapshot::no_entitlements` |
| `Abandon` | the read stored nothing: the pull failed, or no row exists and the erasure fence refused one or its lock was taken |
| `Merge` | `EntitlementSnapshot::merged`, and the statements in `postgres.rs` |
| `Contested` | the row that two answers leave when nobody can order them: free, with a random negative `valid_until` |
| `Erase` | the erasure fences the subject and calls `forget_in_transaction` |
| `erased` in `Write` | `with_erasure_fence`: no row for an erased subject, from a read or from an event |
| `Prepare` | `EntitlementEventHandler::prepare` pulls before the receipt transaction opens |
| `Apply` | `PlatformInbox::receive` writes the receipt and the row in one transaction |
| `Abandon` of a delivery | the pull failed, so there is no receipt and the hub sends the event again |
| `Duplicate` | an event that has a receipt |

## Invariants

- `RowNotBehindEvent`: the row is never older than an event the product applied.
- `NoRevokedGrant`: a read does not answer "paid" from a row older than an applied event that took the
  tier away.
- `NoEndedPlan`: a read does not answer "paid" from a row older than a free answer that reached the cache.
- `NoHiddenPurchase`: a free row older than a paid answer that reached the cache lives no longer than two free
  lives and the clock skew. Then a read asks the hub.
- `PurchaseReachesRow`: a paid answer to a call that saw the present row becomes the row, also when the free row
  has a higher revision.
- `NoRowAfterErasure`: an erased subject has no row.

`rowAt` and `newest` record when the hub gave an answer. When it repeats the answer in the row, the later one counts. The code does not have them, and no action reads
them.

## Configs

| Config | Expect |
|---|---|
| `EntitlementReconcile.cfg` | pass. Two reads and one receiver, clocks one tick apart |
| `EntitlementReconcile_events_fixed.cfg` | pass. One read and two receivers |
| `EntitlementReconcile_current.cfg` | violation: the event deletes the row instead of storing the entitlement |
| `EntitlementReconcile_revision_current.cfg` | violation of `NoEndedPlan`: the revision orders every answer |
| `EntitlementReconcile_erasure_fixed.cfg` | pass. The product erases the subject |
| `EntitlementReconcile_erasure_current.cfg` | violation of `NoRowAfterErasure`: a read stores without looking at the erasure |

Deleting the row looks safe, because the next read pulls. A read that pulled before the change and stores
after the event then finds no row to compare with, and its old answer becomes the row. The user keeps the
tier until the row expires. Storing the newer entitlement leaves a revision that the upsert compares with.

Every behaviour starts without a row. Two reads then ask, one gets "paid", the plan ends and the other gets
"free". Whichever answer arrives second finds the other one in a row it has not seen. The mirror, where the
account buys between the answers, looks the same to the cache. So neither wins. The contested row is expired,
and an answer to a pull that began with it is newer than both. No clock decides the order: a process's clock
only sets how long a free answer lives.

## Limits

- One subject and one product. The gap between a change and its event is outside the model: until the event
  arrives, a live row may answer with the old tier.
- The cache of the model has `with_erasure_fence`. A person who signs in again after an erasure is outside the
  model.
- The hub does not stop twice within the distance of two clocks. A row "no entitlements" of the second time could
  then equal one of the first time, and a pull that began with the first one would take it for its own.
- An answer that never reaches the cache orders nothing, for example one that the erasure fence refuses.
- A row that outlives the hub's `validUntil` inside the grace period is not modelled.

## Trace validation

`entitlement_reconcile_trace.rs` in `baukit-suite` runs the real `Entitlements`, `EntitlementEventHandler`
and inbox against both caches. `clock` is the time of the process that asks. Every pull waits at a gate, so the hub, the clock and the other requests
move while it is held. `rev` and `tier` are the hub's answer for `Pull` and `Prepare`, and the stored row
after the line for every other event. The hub's free answer has no `rev`. Nothing is silent.

| Golden | Verdict |
|---|---|
| `held_read_after_event.ndjson` | accepted. The held read leaves a contested row and asks again |
| `held_read_after_deleted_row_rejected_at_4.ndjson` | rejected at the event. The same schedule, with a handler that deletes the row |
| `plan_returns.ndjson` | accepted. The hub answers the revision it had before the free row |
| `plan_returns_behind_free_row_rejected_at_69.ndjson` | rejected at the last `Store`. The same schedule, with a cache that keeps the free row because its revision is higher |
| `erasure_during_pull.ndjson` | accepted |
| `erasure_during_unfenced_read_rejected_at_9.ndjson` | rejected at the held read. The same schedule, with a read that stores without looking at the erasure |
| `held_paid_answer_after_free_one_rejected_at_5.ndjson` | rejected at the second `Store`, which writes the paid answer over the newer free one |
