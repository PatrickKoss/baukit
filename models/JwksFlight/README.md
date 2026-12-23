# M-14 JwksFlight

The key set an API process keeps from its identity provider. Three requests look up keys, the provider
publishes a new key, a fetch may fail, a clock runs, and any waiting request may be dropped. The HTTP
server drops a request when its client disconnects or its route times out. A fetch may run too long or be
lost with its runtime.

## What maps to what

| Model | Code (`rust/crates/baukit-auth/src/key_flight.rs`) |
|---|---|
| `snapKid`, `snapAt`, `last`, `flight` | `State`: `snapshot` with its `fetched_at`, `last_attempt`, `running` |
| `Fresh`, `Usable`, `Cooldown` | `FetchPolicy`: `fresh_for`, `fresh_for + stale_for`, `cooldown` |
| `lastOk` | `Attempt::outcome` |
| `Limit`, `Overdue` | `wait_limit`, `Shared::give_up_overdue` |
| `Answer` | `Shared::look_up` returns `Fresh`, `Miss`, or `Stale` without a new fetch |
| `Join` | `Shared::look_up` returns `Join`; the request waits in `KeyFlights::wait` |
| `Lead` | `Shared::look_up` returns `Lead`; `Flight::launch` starts the fetch in its own task and aborts an overdue one |
| `Finish(ok, k)` | `Flight::drop`. A panic and a request timeout are `Finish(FALSE, k)`. The set holds keys `1..k` |
| `LateFinish(k)` | `Flight::drop` of a fetch whose `number` is no longer `newest` |
| `Vanish(noticed)` | `Flight::drop` of a task that a runtime shutdown cancelled; `noticed` when `Shared::give_up_overdue` ran before |
| `Cancel` | the future of `JwksCache::key_for` is dropped, or its `wait_limit` ran out |
| `Bogus` | a key id the provider never publishes |

`OldStart` and `OldAcquire` describe the earlier code, where a request fetched inside its own future under
a mutex. They run only in the designs `current`, `detached` and `late_stamp`.

## Invariants

- `UnavailableIsBacked`: a request without a usable key set is refused only within a cooldown of the end of a fetch,
  or while a fetch is overdue.
- `UnknownIsBacked`: a published key id is called unknown only within a cooldown of the end of a fetch that brought a set.
- `OneFetchPerCooldown`: two fetches never start within one cooldown, whatever key ids callers send and
  whenever they hang up. A fetch that vanished does not count.
- `NewestSetStays`: a set never replaces one that the provider wrote after it.

## Configs

| Config | Expect |
|---|---|
| `JwksFlight.cfg` | pass, `Limit` shorter than `Cooldown` |
| `JwksFlight_long_limit_fixed.cfg` | pass, `Limit` longer than `Cooldown` |
| `JwksFlight_cancel_current.cfg` | violation of `UnavailableIsBacked` |
| `JwksFlight_unknown_current.cfg` | violation of `UnknownIsBacked` |
| `JwksFlight_detach_only_current.cfg` | violation of `UnknownIsBacked` |
| `JwksFlight_late_stamp_only_current.cfg` | violation of `OneFetchPerCooldown` |
| `JwksFlight_late_lands_current.cfg` | violation of `NewestSetStays` |
| `JwksFlight_vanish_stamps_current.cfg` | violation of `UnavailableIsBacked` |

Three requests, `Fresh = 2`, `Usable = 4`, `Cooldown = 2`, two published keys and one failed or
lost fetch. The clock runs to 8 in the passing configs and to 5 in the others.

## Counterexamples on the code before the fix

Hang-up: r1 starts the first fetch, which stamps the cooldown, and its client disconnects. The fetch stops
with it. No key set exists, and every request is refused until the cooldown ends.

Rotation: r1 brings a new key id and starts a fetch. r2 brings the same key id, sees the cooldown that r1
stamped, and answers "unknown" while the key is on its way.

## Why both parts are needed

Detach only: the fetch survives the hang-up, but the cooldown is still stamped at the start and checked
before a request can join, so the rotation trace stays.

Late stamp only: a request that hangs up takes its fetch with it and leaves no cooldown. The next request
starts another fetch at once, so callers who send random key ids and disconnect cause one fetch each.

The fix joins a running fetch before it looks at the cooldown, runs the fetch in its own task, and stamps
the cooldown when the fetch ends.

Late lands: r1's fetch reads the old set and hangs. After the limit r2 starts another one, which stores the
rotated set. Then r1's fetch ends and puts the old set back.

Vanish stamps: the first fetch is lost with its runtime and starts a cooldown, though no fetch ended. Callers
cannot shut a runtime down, so skipping that cooldown does not let them cause more fetches.

## Limits

The model has no liveness check. That a request stops waiting comes from the timeout in
`KeyFlights::wait_in_time`, and that the end of a fetch wakes every waiting request comes from
`Flight::drop`. The unit tests cover both, and the bound `MAX_WAITING_LOOKUPS`, which the model leaves out.
`Finish` answers all waiting requests in one step.

A provider can answer with the old set and rotate before the answer lands. The new key is then unknown until
one cooldown after the end of the fetch.

The model has the policy of `JwksCache`. `KeySetCache` runs the same code with three differences that the
model leaves out. A good fetch for a published key id starts no cooldown, so an unknown key id can start a
second fetch right after it. A key id that a fetch did not bring stays unknown for a while without a
new fetch. A stale key is returned while its refresh runs. `key_set_cache_tests.rs` covers them.

## Paired test

The tests in `rust/crates/baukit-auth/src/verifier/jwks_tests.rs`, P-03 among them.

## Trace validation

`JwksFlightTrace.tla` checks a trace against the fixed design. Nothing is silent. `MaxTime` and
`MaxFailures` are 1000 so the trace, not the model bound, decides how long a run is.

The driver is `rust/crates/baukit-auth/src/verifier/trace_tests.rs`. It runs a real `JwksCache` on a manual
clock and paused tokio time against a scripted provider. A model tick is 15 seconds. The driver tells a
`Lead` from a `Join` by the number of fetches the provider saw. `model-traces` runs it with 12 seeds.

| Event | Model action | Emitted in `trace_tests.rs` | `args` | `state` |
|---|---|---|---|---|
| `Tick` | `Tick` | `Machine::tick` after the clock moved | | `now` |
| `Rotate` | `Rotate` | `Machine::rotate` after the provider published the key | | `kid` |
| `Answer` | `Answer(r, k)` | `Machine::look_up` when the lookup returned at once | `request`, `kid` | `answer` (`key`, `unknown` or `unavailable`) |
| `Join` | `Join(r, k)` | `Machine::look_up` when it waits and no fetch started | `request`, `kid` | |
| `Lead` | `Lead(r, k)` | `Machine::look_up` when it waits and a fetch started | `request`, `kid` | |
| `Cancel` | `Cancel(r)` | `Machine::cancel` after the lookup was aborted | `request` | |
| `Finish` | `Finish(ok, k)` | `Machine::finish` after every waiting lookup returned | `kid`, `ok` | `answers` (per waiting request) |

Goldens in `traces/`: `callers_join_and_hang_up.ndjson` is a seed with a rotation during a fetch, two joins
and a hang-up. In `an_overdue_fetch_is_replaced.ndjson` a lookup replaces a fetch that ran for three ticks.
`cooldown_before_join_rejected_at_12.ndjson` is the same seed with the cooldown stamped at
the start and checked before `running` in `Shared::look_up`: line 12 answers "unknown" during a fetch.
`cooldown_from_first_fetch_rejected_at_12.ndjson` keeps the first good `last_attempt` in `Flight::drop`: line 12
starts a fetch within the cooldown of the last one.
