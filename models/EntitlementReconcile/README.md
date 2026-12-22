# M-12 EntitlementReconcile

One subject's entitlement in a product. Reads answer from a cached row and pull from the hub when the row
is missing or too old. The hub sends an event for every change. Events come late, twice and out of order,
and a pull can be slower than an event. The hub can also answer that it knows no entitlements, and the product can
erase the subject.

## What maps to what

| Model | Code |
|---|---|
| `hub` | the hub's entitlement and its revision |
| `cache` | the row in `PostgresEntitlementCache` (`postgres.rs`) or `InMemoryEntitlementCache` (`memory.rs`) |
| `CachedRead`, `Pull`, `Store` | `Entitlements::read`: answer from a live row, or pull and put |
| `Abandon` | the read stored nothing: the pull failed, or no row exists and the lock of the erasure fence was taken |
| `Stored` | `EntitlementCache::store_after`: a free row the pull began at is replaced, otherwise a newer revision wins, or the same revision with a longer life |
| `SetActive` | the hub closes the account or opens it again, without a new revision |
| `FreeRevision` | `EntitlementSnapshot::no_entitlements`: 0 without a row, one above a paid row, unchanged above a free row |
| `Valid` | `pull_checked` refuses an answer older than the paid row it began at |
| `Erase` | the erasure fences the subject and calls `forget_in_transaction` |
| `Prepare` | `EntitlementEventHandler::prepare` pulls before the receipt transaction opens |
| `Apply` | `PlatformInbox::receive` writes the receipt and the row in one transaction |
| `AbandonEvent` | the pull failed, so there is no receipt and the hub sends the event again |
| `Duplicate` | an event that has a receipt |

## Invariants

- `RowNotBehindEvent`: the row is never older than an event the product applied.
- `NoRevokedGrant`: a read does not answer "paid" from a row older than an applied event that took the
  tier away.
- `PurchaseReachesRow`: while the row is the one a pull began at, a paid answer becomes the row.
- `NoRowAfterErasure`: an erased subject has no row.

## Configs

| Config | Expect |
|---|---|
| `EntitlementReconcile.cfg` | pass |
| `EntitlementReconcile_current.cfg` | violation of `RowNotBehindEvent`: the event deletes the row instead of storing the entitlement |
| `EntitlementReconcile_free_fixed.cfg` | pass |
| `EntitlementReconcile_free_current.cfg` | violation of `PurchaseReachesRow`: every free answer raises the cached revision |
| `EntitlementReconcile_erasure_fixed.cfg` | pass |
| `EntitlementReconcile_erasure_current.cfg` | violation of `NoRowAfterErasure`: a read stores without looking at the erasure |

Deleting the row looks safe, because the next read pulls. A read that pulled before the change and stores
after the event then finds no row to compare with, and its old answer becomes the row. The user keeps the
tier until the row expires. Storing the newer entitlement leaves a revision that the upsert compares with.

## Limits

- One subject and one product. The gap between a change and its event is outside the model: until the event
  arrives, a live row may answer with the old tier.
- The model has the cache with `with_erasure_fence`. A person who signs in again after an erasure is
  outside the model.
- A pull that began at a free row takes the row as unchanged when it finds an equal one. Two free answers
  within one second have the same deadline and can be equal. `Distinct` leaves that case out: the account
  would have to buy, close and answer free again within the second in which a pull is held.
- Without a row before the pull, a paid answer that is held while the account closes can replace the free
  row of revision 0, because the hub gives it a longer life.
- A row that outlives the hub's `validUntil` inside the grace period is not modelled.

## Trace validation

`entitlement_reconcile_trace.rs` in `baukit-suite` runs the real `Entitlements`, `EntitlementEventHandler`
and inbox against both caches. Every pull waits at a gate, so the hub, the clock and the other requests
move while it is held. `rev` and `tier` are the hub's answer for `Pull` and `Prepare`, and the stored row
after the line for every other event. Nothing is silent.

| Golden | Verdict |
|---|---|
| `held_read_after_event.ndjson` | accepted |
| `plan_returns.ndjson` | accepted |
| `erasure_during_pull.ndjson` | accepted |
| `plan_returns_after_counted_answers_rejected_at_9.ndjson` | rejected at the second free answer. The same schedule, with a revision that every free answer raises |
| `erasure_during_unfenced_read_rejected_at_9.ndjson` | rejected at the held read. The same schedule, with a read that stores without looking at the erasure |
| `held_read_after_deleted_row_rejected_at_4.ndjson` | rejected at the event. The same schedule, with a handler that deletes the row |
