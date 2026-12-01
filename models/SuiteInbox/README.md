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

`SuiteInboxTrace.tla` checks a trace against `SuiteInbox` with two events, two workers and the bounds
raised to 100 (`SuiteInboxTrace.cfg`). Nothing is silent: every send, pre-read, receipt transaction,
cancellation and purged receipt logs a line.

The driver is `rust/crates/baukit-suite/tests/inbox_trace.rs` (Docker). The hub sends
`family.membership_changed` events `e1` (revision 1) and `e2` (revision 2) to the real
`PostgresPlatformInbox::receive`. The handler's `prepare` waits at a gate, so a request can sit between the
pre-read and the receipt transaction while the other worker runs, be dropped there (`Cancel`), or commit.
`handle` raises `product_state.rev` only to a newer revision, inside the receipt transaction. A tampered
body is a different body hash under an id the hub already saw acknowledged. Purge calls
`purge_received_before` with a cutoff in the future and logs one `Purge` per deleted receipt. `Cancel` only
drops a request at the gate; the model's cancel from `sent` is not driven. `model-traces` runs 10 seeds.

| Event | Model action | Emitted in `inbox_trace.rs` | `args` | `state` |
|---|---|---|---|---|
| `Send` | `Send(w, e, b)` | `Machine::send` before `receive` is called | `w`, `e`, `body` | |
| `PreRead` | `PreRead(w)` | `Machine::send` when `prepare` was reached, or `receive` answered first | `w` | `outcome` (`prepared`, `duplicate`, `conflict`) |
| `Commit` | `Commit(w)` | `Machine::commit` after the gate opened and `receive` returned | `w` | `outcome` (`applied`, `duplicate`, `conflict`), `stateRev`, `effect` |
| `Cancel` | `Cancel(w)` | `Machine::cancel` after the request was aborted at the gate | `w` | |
| `Purge` | `Purge(e)` | `Machine::purge` for each receipt `purge_received_before` deleted | `e` | |

Goldens in `traces/`: `concurrent_claims_purge_and_tamper.ndjson` is seed 10.
`second_claim_applies_rejected_at_11.ndjson` is the same seed with the `inserted == 0` branch in
`receive` skipped, so a request that lost the receipt race runs the handler and answers `applied`. The
revision guard keeps `effect` false, but the answer is wrong, and line 11 is rejected. That mutation was
rejected on 6 of the 10 seeds.

Production emission, for TV-E4, would go in `platform/postgres.rs`: `PreRead` after the first receipt read
in `receive`, `Commit` after `tx.commit()` or at the in-transaction duplicate and conflict returns, and
`Purge` in `purge_received_before` (it would need the deleted ids from a `RETURNING` clause). `Send` and
`Cancel` happen at the hub and the HTTP layer, outside the inbox.
