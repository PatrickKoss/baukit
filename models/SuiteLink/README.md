# M-04 SuiteLink

Suite account linking for one link request between an initiator app I and an authorizer app A, with two
concurrent `complete` calls, exchange retries after a timeout, revocation and expiry. No known finding; the
model guards the protocol against regressions.

## What maps to what

| Model | Code (`rust/crates/baukit-suite/src/services/link.rs`) |
|---|---|
| `Start` | `start` |
| `Authorize` | `authorize` at A; the callback carries the code to I |
| `Expire` | request and code expiry (`SUITE_REQUEST_LIFETIME_SECONDS`, `SUITE_CODE_LIFETIME_SECONDS`) |
| `CompletePrepare` | `complete`, first transaction: `request_for_owner_for_update`, `validate_complete`, `prepared_exchange` |
| `ExchangeAtA` | `exchange_inner` at A in one transaction; `delivered = FALSE` is a timeout after A committed, and `exchange_with_peer` calls again |
| `Persist` | `persist_completed`: re-validates under the row lock, consumes, `replace`, `record_request_link` |
| `RevokeAtI`, `RevokeAtA`, `DeliverRevoke` | `disconnect`, `replace` and the peer revoke outbox |

## Invariants

- `AtMostOneLinkPerRequest`: one initiator link insert per request, one authorizer link insert per code.
- `ConsumedImpliesLinkId`: a consumed request records its link id.
- `CompletionIdempotent`: every `complete` that returns a link returns the same one.
- `InitiatorImpliesAuthorizer`: an active initiator link implies A created its side.

## Configs

| Config | Expect |
|---|---|
| `SuiteLink.cfg` | pass |

Two completers, up to 4 exchange calls. A probe invariant confirmed the model reaches the state where both
completes return the link, so the invariants are not vacuous.

## Paired test

The suite link service tests (concurrent completes, exchange replay after timeout) in
`rust/crates/baukit-suite/tests`.

## Trace validation

`SuiteLinkTrace.tla` checks a trace against `SuiteLink` with two completers and `MaxExchanges = 20`
(`SuiteLinkTrace.cfg`). It covers `Start`, `Authorize`, `CompletePrepare`, `ExchangeAtA` and `Persist`. The
driver does not drive `Expire` or the revoke actions, so those never appear.

The driver is the `link_trace` module of `rust/crates/baukit-suite/tests/protocol.rs`
(`tests/support/link_trace.rs`, Docker). Alpha (initiator) and beta (authorizer) run the real
`SuiteLinkService` on two PostgreSQL containers. Alpha's peer port is `GatedPeer`: an exchange waits at a
gate, calls beta's `exchange` in process, and can report `Timeout` after beta committed, which makes
`exchange_with_peer` call again. The driver runs one completer at a time up to the gate or to its answer, so
two completers can both sit between `CompletePrepare` and `ExchangeAtA`. An exchange beta answered runs on
into `persist_completed` before the next step; the model allows other steps in between, the driver does not.
`exchange_with_peer` retries a timeout once, so the driver times out only a first call. `model-traces` runs
6 seeds (`baukit-suite:protocol/link_trace`).

| Event | Model action | Emitted in `link_trace.rs` | `args` | `state` |
|---|---|---|---|---|
| `Start` | `Start` | `Machine::new` after alpha's `start` | | |
| `Authorize` | `Authorize` | `Machine::new` after beta's `authorize` | | |
| `CompletePrepare` | `CompletePrepare(c)` | `Machine::prepare` when the exchange reached the gate, or `complete` answered first | `c` | `result`, only when `complete` answered |
| `ExchangeAtA` | `ExchangeAtA(c, d)` | `Machine::exchange` once beta answered | `c`, `delivered` | `link` (the id the exchange carried), `ok` (beta answered with a link) |
| `Persist` | `Persist(c)` | `Machine::exchange` when `complete` returned after a delivered answer | `c` | `result` |

Link ids map to `"Li"` for the id the first exchange carried and `"other"` for any other; an error is
`"none"`.

Goldens in `traces/`: `two_completers_one_link.ndjson` is seed 2, both completers prepared before either
exchanged, and both return the same link. `fresh_prepare_per_complete_rejected_at_4.ndjson` is seed 2 with
`prepared_exchange` ignoring the stored exchange: the second completer's prepare fails instead of reusing
link `Li`, and line 4 is rejected. Seeds 2, 3 and 6 race both completers and all three are rejected under
that mutation. The first version of the trace spec accepted it, because a prepared completer's `result` is
also `None`; `CompletePrepare` now requires the `result` key exactly when the completer finished.

Production emission, for TV-E4, would go in `services/link.rs`: `Start` in `start`, `Authorize` in
`authorize`, `CompletePrepare` after the first commit in `complete` (or at its `ExistingLink` return),
`ExchangeAtA` in `exchange_inner` on the authorizer, and `Persist` after the commit in `persist_completed`.
`delivered` is only known at the initiator, so it would come from `exchange_with_peer`.
