# M-05 SuiteInbox

The hub-to-product platform event inbox: at-least-once redelivery from the hub, `prepare` outside the
transaction, request cancellation, and receipt purge after 30 days. No known finding.

## What maps to what

| Model | Code |
|---|---|
| `Send` | the hub delivering or redelivering an event; a changed body only for an id it already delivered (bodies are HMAC-signed, `platform/receiver.rs`) |
| `PreRead` | `PostgresPlatformInbox::receive` (`rust/crates/baukit-suite/src/platform/postgres.rs`): the receipt read outside any transaction; duplicate or `EventIdConflict` (409), else `handler.prepare` |
| `Commit` | the transaction: `INSERT ... ON CONFLICT DO NOTHING`, re-read on conflict, `handler.handle`, commit |
| `Cancel` | the request future dropped or `prepare` failing before commit |
| `Purge` | `purge_received_before` |
| `stateRev` | a revision-guarded product handler (applies an event only when its revision is newer) |

## Properties

- `ExactlyOneEffect`: the guarded handler changes product state at most once per event, also when the
  receipt was purged and the hub redelivers.
- `AckedImpliesApplied`: a 2xx for an event means its revision, or a newer one, is applied.
- `ChangedBodyIs409`: a changed body for a stored id is never acknowledged.
- `EveryEventAcked` (liveness, at-least-once): every event is eventually acknowledged. Fairness: the hub
  resends each unacked event under strong fairness (worker slots free up intermittently), each request in
  flight is processed under weak fairness, purge is unfair, and cancellation happens at most `MaxCancels`
  times, which stands in for "not forever".

A handler without a revision guard would apply an event twice after purge plus redelivery. The model
assumes the guard, as the plan's invariant does.

## Configs

| Config | Expect |
|---|---|
| `SuiteInbox.cfg` | pass |

Two events, two concurrent requests, `MaxCancels = 2`.

## Paired test

The platform inbox tests in `rust/crates/baukit-suite/tests` (duplicate, conflict, concurrent claims).

## Trace validation

`SuiteInboxTrace.tla` checks a trace against `SuiteInbox` with the bounds raised to 100
(`SuiteInboxTrace.cfg`). `Events` and `Workers` are the event ids and workers the trace names, and
`TraceRevOf` replaces `RevOf` with the revision each event's `Send` logged. `SuiteInbox.tla` is unchanged.
Nothing is silent: every send, pre-read, receipt transaction, cancellation and purged receipt logs a line.

`PostgresPlatformInbox` (`rust/crates/baukit-suite/src/platform/postgres.rs` and `inbox_trace.rs`) logs
every line but `Send` itself with the `trace-validation` feature. The hub's `Send` comes from
`hub_stand_in::InboxSendTrace`. All lines go to `baukit_trace_events`, each with a `seq` from
`baukit_trace_seq`, in the transaction of the change it describes. A traced pre-read takes a shared
advisory lock and the receipt and purge transactions take it exclusively, so the table's order is the order
PostgreSQL applied the steps. The model's worker is the delivery attempt (`x-suite-delivery-id`). A request
killed with its process leaves its worker in flight, which the model allows.

| Event | Model action | Emitted by | `args` | `state` |
|---|---|---|---|---|
| `Send` | `Send(w, e, b)` | the hub, `InboxSendTrace::send`, before it posts the attempt | `w`, `e`, `rev`, `body` | |
| `PreRead` | `PreRead(w)` | `receive`, in the pre-read transaction | `w` | `outcome` (`prepared`, `duplicate`, `conflict`) |
| `Commit` | `Commit(w)` | `receive`, in the receipt transaction before it commits | `w` | `outcome` (`applied`, `duplicate`, `conflict`) |
| `Cancel` | `Cancel(w)` | `receive`, when a request in flight returns an error or is dropped before the receipt transaction commits | `w` | |
| `Purge` | `Purge(e)` | `purge_received_before`, for each receipt it deleted | `e` | |

The production `Commit` does not log `stateRev` or `effect`, because the inbox does not know the
product's state. The schema still allows them. The driver `rust/crates/baukit-suite/tests/inbox_trace.rs`
(Docker) instead asserts that the revision-guarded handler changed product state at most once per event.

The driver logs only `Send` and holds requests at a gate. The hub sends `family.membership_changed` events
`e1` (revision 1) and `e2` (revision 2) from workers `w1` and `w2`. The handler's `prepare` waits at the
gate, so a request can sit between the pre-read and the receipt transaction while the other worker runs,
be dropped there (`Cancel`), or commit. A tampered body is a different body hash under an id the hub already
saw acknowledged. Purge calls `purge_received_before` with a cutoff in the future. After every step the
driver compares the table with the lines it expects from the answers it saw. `model-traces` runs 10
seeds. `scripts/trace-e2e.sh platform-fixture` runs the same check against a generated platform product
(scenario `suite-peer-leaves`).

Goldens in `traces/`: `concurrent_claims_purge_and_tamper.ndjson` is seed 10.
`second_claim_applies_rejected_at_11.ndjson` is the same seed with the `inserted == 0` branch in
`receive` skipped, so a request that lost the receipt race runs the handler and answers `applied`. The
revision guard keeps product state right, but the answer is wrong, and line 11 is rejected.
