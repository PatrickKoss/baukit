# M-08 MembershipCache

Organization membership cached per replica, a hub that removes a member or changes their role, a clock,
and optional event delivery to each replica. Settles F-39.

## What maps to what

| Model | Code (`rust/crates/baukit-suite/src/platform/plan_organization.rs`) |
|---|---|
| `until`, `TTL` | `HubOrganizationPlans.members`, `ORGANIZATION_CACHE_TTL_SECONDS` |
| `CachedRequest` | `is_member` with a fresh entry (`cached_member`) |
| `StartRead`, `FinishRead` | `hub_member` (an await on the hub), then `members.insert` for a member |
| `Allows` | current: `is_member` drops the role; fixed: `require_role(Member)` on the returned role |
| `Remove`, `ChangeRole`, `DeliverEvent` | `organization.membership_changed` and role events; today no public `evict` exists |
| `Tick` | the clock (fixed design: injectable) |

Fixed design: `evict(org, subject)` on every event, the role returned with membership, and an entry stored
by `FinishRead` only if no eviction ran on that replica since the hub read started.

## Invariants

- `NoGrantAfterTTL`: removed, and `now - t_remove > TTL`, implies not granted.
- `NoGrantAfterEvent`: once a removal or role event reached the replica, the old grant is gone.
- `NoGrantAfterRemovalEvent`: the same for removal alone.
- `BillingNeverGranted`: a Billing-role member never passes `require_role(Member)`.

## Configs

| Config | Expect |
|---|---|
| `MembershipCache.cfg` | pass |
| `MembershipCache_current.cfg` | violation of `BillingNeverGranted` |
| `MembershipCache_evict_current.cfg` | violation of `NoGrantAfterRemovalEvent` |
| `residual/NaiveEviction.cfg` | violation, not run in CI (see below) |

Replicas r1 and r2, `TTL = 2`, `MaxTime = 4`. Time does not pass while a hub read is in flight.

## Counterexamples on today's code

Role: the hub changes the member's role to Billing. Replica r1 misses its cache, reads the hub, sees a
member, and grants: `is_member` drops the role.

Eviction: r1 starts a hub read and sees a member. The admin removes the member and the event reaches r1,
which has no way to evict. The read finishes and caches the member, and every request for the next TTL is
granted.

## Design note for the fix

`residual/NaiveEviction.cfg` adds `evict` but stores the hub answer without the epoch check. The same trace
still fails: the read started before the eviction and re-caches the removed member for a full TTL after the
event. The fix needs a per-key generation (or a compare against an eviction counter) between the hub read
and the insert. Run it from this directory with `tlc2.TLC -deadlock -config residual/NaiveEviction.cfg
MembershipCache.tla`.

## Paired test

P-15 (organization plans with an injectable clock: after a removal event `is_member` is false; without an
event, false once the TTL passed; Billing never passes `require_role(Member)`).

## Trace validation

`MembershipCacheTrace.tla` checks a trace against the fixed design (`MembershipCacheTrace.cfg`, two
replicas, `TTL = 2`). Nothing is silent: every hub change, event delivery, clock tick and request step logs
a line. `MaxTime` is 1000 so the trace, not the model bound, decides how long the clock runs.

The driver is `rust/crates/baukit-suite/tests/membership_trace.rs`. Each replica is a real `HubAccountPlan`
with its own member cache; both share one hub and one test clock, and a model tick is half of
`ORGANIZATION_CACHE_TTL_SECONDS`. Events reach a replica through `MembershipEvictionHandler`. A hub read
blocks on a gate, so ticks are skipped while one is in flight (the model's `Tick` requires no read), and
deliveries and the other replica's steps run in between. `model-traces` runs it with 12 seeds.

| Event | Model action | Emitted in `tests/membership_trace.rs` | `args` | `state` |
|---|---|---|---|---|
| `Tick` | `Tick` | `Machine::tick` after the clock moved | | `now` |
| `Remove` | `Remove` | `Machine::remove` after the hub dropped Alice | | |
| `ChangeRole` | `ChangeRole` | `Machine::change_role` after Member became Billing | | |
| `DeliverEvent` | `DeliverEvent(r)` | `Machine::deliver` after the handler returned | `replica` | |
| `CachedRequest` | `CachedRequest(r)` | `Machine::request` when `membership` returned without a hub read | `replica` | `role` (`member`, `billing` or `none`) |
| `StartRead` | `StartRead(r)` | `Machine::request` once the hub read started | `replica` | `member`, `role` (the hub's answer) |
| `FinishRead` | `FinishRead(r)` | `Machine::finish_read` after `membership` returned | `replica` | `role` (`none` unless it stored the entry) |

Goldens in `traces/`: `eviction_overtakes_read.ndjson` is a seed where a delivery lands while r1's hub read
is in flight and `membership` answers `none`. `no_epoch_check_rejected_at_6.ndjson` comes from the same seed
with the epoch comparison in `HubOrganizationPlans::membership` disabled: the stale read stores its role
and returns `billing`, which line 6 rejects. That mutation was rejected on 5 of the 12 seeds.

Production emission, for TV-E4, would go in `plan_organization.rs`: `CachedRequest` in `cached_member`,
`StartRead` after `hub_member` answers, `FinishRead` after the epoch check in `membership`, and
`DeliverEvent` in `evict_member`. The hub-side events (`Remove`, `ChangeRole`) belong to the account hub,
outside baukit.
