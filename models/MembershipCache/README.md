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
| `Remove`, `ChangeRole`, `DeliverEvent` | `organization.membership_changed` and role events; `MembershipEvictionHandler` evicts the member |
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

## Counterexamples on the code before the fix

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

### Production emission

With the `trace-validation` feature, baukit-suite logs the replica side itself. `HubAccountPlan` gets a
`MembershipTrace` through `with_membership_trace`. `HubOrganizationPlans::membership` logs `CachedRequest`
on a cache hit, `StartRead` once `hub_member` answered and `FinishRead` after the epoch check.
`MembershipEvictionHandler::with_trace` logs `DeliverEvent` after the eviction, once per event id, because
the handler evicts in both `prepare_at` and `handle`. The account hub lives outside baukit, so
`MembershipHubTrace` logs `Remove` and `ChangeRole` for a hub stand-in. Without the feature every method is
a no-op that returns a ready future.

Ordering follows the JobLease pattern, with the hub as the serializer. The hub keeps a Lamport clock and
ticks it on every change and every read answer. A hub change is written at `seq = 2 * clock`. A replica
keeps the highest hub clock it has seen and writes its own lines at `seq = 2 * seen + 1`, so each replica
line sorts after the hub change it saw and before the next one. The clock reaches the replica in two ways:
`OrganizationGrants::subject_organizations_traced` on a read answer (a default method that returns `None`), and the delivery's `tracestate` (`baukit=lc:N`),
which `PlatformReceiver` parses onto `PlatformEvent::trace_clock`. A merge sorts by
`(seq, clock, node, file, line)`.

Every line carries `args.member`, `{organization uuid}-{hex(subject)}`. `MembershipCacheTrace.project`
names that key, so `trace-check.sh` checks each organization and subject pair as its own trace. The model
has one member, and no action on one pair reads or writes another pair's state, so the split loses nothing.

The driver is `rust/crates/baukit-suite/tests/membership_hub_trace.rs`: a hub stand-in, two replicas each
with a real `PostgresPlatformInbox` in its own schema of one testcontainers Postgres, and signed deliveries
through `PlatformReceiver`. It covers a remove that lands during a read (with a redelivery), a role change
seen by both replicas, and an eviction after a TTL tick. It writes the merged trace before it compares
answers, so a reverted bug fails the test and also leaves a trace for TLC.

Ticks are not logged in production. `SilentTick` lets one happen only while some replica holds a fresh entry,
since later ticks change no guard. Without that bound a rejected trace explored every clock value up to
`MaxTime` and timed out instead of reporting a line.

Goldens from this driver: `hub_and_replicas.ndjson` is accepted. `no_eviction_rejected_at_5.ndjson` comes
from `MembershipCache_evict_current.cfg` reverted into the code (the body of
`HubOrganizationPlans::evict_member` replaced by `let _ = (organization_id, suite_subject);`): the read
that overlapped the remove stores `member`, and line 5, a `FinishRead`, is rejected.
`role_dropped_rejected_at_16.ndjson` comes from `MembershipCache_current.cfg` reverted into the code
(`hub_member` answers `OrganizationRole::Member` for every member instead of `item.account_role`): after
the role change, line 16, a `StartRead` whose answer still says `member`, is rejected.

Known gaps:

- A delivery that lands between the replica's epoch capture and the hub's answer carries a clock the
  `StartRead` line does not know yet, so the merge may put `DeliverEvent` before `StartRead` and a correct
  run gets rejected. The driver avoids it by holding the read until the hub has answered.
- Organization updates and seat changes evict too, but the model has no action for them.
- The HTTP `HubOrganizations` client reads the clock from the answer's `tracestate`. A hub that sends none
  gives lines without an order. `scripts/trace-e2e.sh`'s `membership-cache` scenario runs a hub stand-in
  that sends it.
