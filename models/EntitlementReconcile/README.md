# M-12 EntitlementReconcile

One subject's entitlement in a product. Reads answer from a cached row and pull from the hub when the row
is missing or too old. The hub sends an event for every change. Events come late, twice and out of order,
and a pull can be slower than an event.

## What maps to what

| Model | Code |
|---|---|
| `hub` | the hub's entitlement and its revision |
| `cache` | the row in `PostgresEntitlementCache` (`postgres.rs`) or `InMemoryEntitlementCache` (`memory.rs`) |
| `CachedRead`, `Pull`, `Store` | `Entitlements::read`: answer from a live row, or pull and put |
| `Abandon` | the read stored nothing: the pull failed, or no row exists and the erasure fence refused one or its lock was taken |
| `Upsert` | the condition of the upsert: a newer revision, or the same revision with a longer life |
| `Prepare` | `EntitlementEventHandler::prepare` pulls before the receipt transaction opens |
| `Apply` | `PlatformInbox::receive` writes the receipt and the row in one transaction |
| `AbandonEvent` | the pull failed, so there is no receipt and the hub sends the event again |
| `Duplicate` | an event that has a receipt |

## Invariants

- `RowNotBehindEvent`: the row is never older than an event the product applied.
- `NoRevokedGrant`: a read does not answer "paid" from a row older than an applied event that took the
  tier away.

## Configs

| Config | Expect |
|---|---|
| `EntitlementReconcile.cfg` | pass |
| `EntitlementReconcile_current.cfg` | violation of `RowNotBehindEvent`: the event deletes the row instead of storing the entitlement |

Deleting the row looks safe, because the next read pulls. A read that pulled before the change and stores
after the event then finds no row to compare with, and its old answer becomes the row. The user keeps the
tier until the row expires. Storing the newer entitlement leaves a revision that the upsert compares with.

## Limits

- One subject and one product. The gap between a change and its event is outside the model: until the event
  arrives, a live row may answer with the old tier.
- `PostgresEntitlementCache::with_erasure_fence` lets an event of an erased subject create no row. The
  model has no erasure.
- A row that outlives the hub's `validUntil` inside the grace period is not modelled.

## Trace validation

`entitlement_reconcile_trace.rs` in `baukit-suite` runs the real `Entitlements`, `EntitlementEventHandler`
and inbox against both caches. Every pull waits at a gate, so the hub, the clock and the other requests
move while it is held. `rev` and `tier` are the hub's answer for `Pull` and `Prepare`, and the stored row
after the line for every other event. Nothing is silent.

| Golden | Verdict |
|---|---|
| `held_read_after_event.ndjson` | accepted |
| `held_read_after_deleted_row_rejected_at_4.ndjson` | rejected at the event. The same schedule, with a handler that deletes the row |
