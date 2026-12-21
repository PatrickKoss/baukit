# M-14 JwksFlight

The key set an API process keeps from its identity provider. Three requests look up keys, the provider
publishes a new key, a fetch may fail, a clock runs, and any waiting request may be dropped. The HTTP
server drops a request when its client disconnects or its route times out.

## What maps to what

| Model | Code (`rust/crates/baukit-auth/src/verifier/jwks.rs`) |
|---|---|
| `snapKid`, `snapAt`, `last`, `flight` | `State`: `snapshot` with its `fetched_at`, `last_attempt`, `running` |
| `Fresh`, `Usable`, `Cooldown` | `JwksPolicy`: `ttl`, `ttl + stale_grace`, `cooldown` |
| `Answer` | `Shared::look_up` returns `Fresh`, `Refused`, or `Stale` without a new fetch |
| `Join` | `Shared::look_up` returns `Join`; the request waits in `arrived_key` |
| `Lead` | `Shared::look_up` returns `Lead`; `Flight::launch` starts the fetch in its own task |
| `Finish(ok)` | `Flight::drop`. A panic, a request timeout and a runtime shutdown are `Finish(FALSE)` |
| `Cancel` | the future of `JwksCache::key_for` is dropped |
| `Bogus` | a key id the provider never publishes |

`OldStart` and `OldAcquire` describe the earlier code, where a request fetched inside its own future under
a mutex. They run only in the designs `current`, `detached` and `late_stamp`.

## Invariants

- `UnavailableIsBacked`: a request without a usable key set is refused only within a cooldown of the end of a fetch.
- `UnknownIsBacked`: a published key id is called unknown only within a cooldown of the end of a fetch.
- `OneFetchPerCooldown`: two fetches never start within one cooldown, whatever key ids callers send and
  whenever they hang up.

## Configs

| Config | Expect |
|---|---|
| `JwksFlight.cfg` | pass |
| `JwksFlight_cancel_current.cfg` | violation of `UnavailableIsBacked` |
| `JwksFlight_unknown_current.cfg` | violation of `UnknownIsBacked` |
| `JwksFlight_detach_only_current.cfg` | violation of `UnknownIsBacked` |
| `JwksFlight_late_stamp_only_current.cfg` | violation of `OneFetchPerCooldown` |

Three requests, `Fresh = 2`, `Usable = 4`, `Cooldown = 2`, two published keys and one failed fetch. The
clock runs to 8 in `JwksFlight.cfg` and to 5 in the others.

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

## Limits

The model has no liveness check. That a fetch ends comes from the request timeout of the HTTP client, and
that its end wakes every waiting request comes from `Flight::drop`, which the unit tests cover. `Finish`
answers all waiting requests in one step.

`Finish` reads the provider's keys at the moment the fetch ends. A real provider can answer with the old set
and rotate before the answer lands. The new key is then unknown until one cooldown after the end of the fetch.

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
| `Finish` | `Finish(ok)` | `Machine::finish` after every waiting lookup returned | `ok` | `answers` (per waiting request) |

Goldens in `traces/`: `callers_join_and_hang_up.ndjson` is a seed with a rotation during a fetch, two joins
and a hang-up. `cooldown_before_join_rejected_at_12.ndjson` is the same seed with the cooldown stamped at
the start and checked before `running` in `Shared::look_up`: line 12 answers "unknown" during a fetch.
`cooldown_from_first_fetch_rejected_at_12.ndjson` keeps the first `last_attempt` in `Flight::drop`: line 12
starts a fetch one tick after the last one ended.
