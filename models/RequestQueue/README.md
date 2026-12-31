# M-27 RequestQueue

One request that waits on a device until the server has done it. Two tabs share it. They close or crash at any
moment, requests arrive late or never, and the server forgets old receipts.

## The protocol

1. A tab works on the request only during its turn, which is a Web Lock.
2. It marks the request as `uncertain` before it sends. Only proof that a first send never left turns it back to
   `waiting`. Only a `waiting` request can be withdrawn.
3. While the key is young, the queue repeats the request with the same key.
4. A 4xx after one single send is a refusal. After more than one, an earlier send can have worked, so the queue
   asks the app first.
5. When the key is too old, the queue asks too. It takes a new key only after "not applied".

## What maps to what

| Model | Code in `sync-client/src/requests` |
|---|---|
| `TakeTurn`, `EndRun` | `takeTurn`, and the end, the time limit or the crash of a run |
| `Send` | `RequestList.claim` and then `send` of the kind |
| `NeverLeft` | `neverLeft` in `RequestSender.send`, from `requestsSent` |
| `HearOk` | `RequestSender.finish` |
| `HearRefusal`, `HearExpired`, `Ask` | `RequestSender.send` and `ask`, with the answer of `isApplied` |
| `StillStored` | the comparison of the key in `RequestList.settle` |
| `Withdraw` | `RequestList.withdraw` |
| `Expire`, `Forget` | `repeatForMs` passes, and later the `forget_at` of the server |

## Invariants

- `AtMostOneEffect`: the request happens at most once.
- `RefusedHasNoEffect` and `WithdrawnHasNoEffect`: the list never says so about a request that happened.
- `FinalIsOver`: no send of such a request can still arrive.
- `DoneHasEffect`: a request leaves the list as done only after it happened.

## Configs

| Config | Expect |
|---|---|
| `RequestQueue.cfg` | pass |
| `RequestQueue_no_turns_current.cfg` | violation of `RefusedHasNoEffect`: one tab hears a 4xx for its first send while another tab sends the same request |
| `RequestQueue_mark_after_send_current.cfg` | violation of `WithdrawnHasNoEffect`: the user withdraws a request that is on its way |
| `RequestQueue_refusal_unasked_current.cfg` | violation of `RefusedHasNoEffect`: the first send worked, and its repeat gets a 4xx |
| `RequestQueue_expired_unasked_current.cfg` | violation of `RefusedHasNoEffect`: the first send worked, and its repeat gets a 409 for an expired receipt |
| `RequestQueue_new_key_in_doubt_current.cfg` | violation of `AtMostOneEffect`: the queue takes a new key while a send with the old one can still arrive |

## Trace validation

`typescript/packages/sync-client/src/requests-trace.property.test.ts` runs two real queues over one stored request.
Tabs crash and open again, runs end early, requests arrive late or get lost, the server refuses, the user withdraws,
and days pass. With `BAUKIT_TRACE_DIR` set, each run writes `RequestQueue/request_queue-<n>.ndjson`, and
`RequestQueueTrace.tla` checks it with the constants of `RequestQueue.cfg` and room for 64 keys and sends. Nothing is
silent. The request is stored before the first line.

| Event | Seen by | `args` | `state` |
|---|---|---|---|
| `TakeTurn`, `EndRun` | the Web Lock | `tab` | none |
| `Send` | the storage: the mark | `send`, `tab` | `key`, `state` |
| `CallSend` | the `fetch` of the app | `key`, `tab` | none |
| `NeverLeft`, `HearOk`, `HearRefusal` | the storage | `tab` | `key`, `state` |
| `HearRefusalOfRepeat`, `HearExpired` | the storage, together with the next `Ask` | `tab` | none, the queue stores nothing yet |
| `Ask` | the server for the answer, the storage for what follows | `said`, `tab` | `key`, `state`, and `cause` of an unknown request |
| `Withdraw` | the storage | none | `key`, `state` |
| `Commit` | the test's server | `send` | `effects` |
| `Refuse`, `SayExpired`, `Lose` | the test's server and network | `send` | none |
| `Expire`, `Forget` | the test's clock | `key` | none |

`Send` of the model is the mark and the call in one step. The trace has both, and `CallSend` must follow its mark and
carry the stored key. A mark whose request never leaves the device ends as `Lose`. Golden traces in `traces/`:

| File | Expect | Shows |
|---|---|---|
| `lost_answer_repeats_key.ndjson` | accepted | the answer gets lost, and the other tab repeats the request with the same key |
| `expired_key_is_asked.ndjson` | accepted | the server says the key expired, and the queue asks the app at once |
| `refused_repeat_is_asked.ndjson` | accepted | a 4xx for a repeat leads to a question, and "not applied" makes it a refusal |
| `refusal_waits_for_late_send.ndjson` | accepted | the first send is still on its way, so the request stays unknown until it is lost |
| `old_key_finds_late_effect.ndjson` | accepted | the first send arrives after a week, and the next question finds its effect |
| `new_key_after_not_applied.ndjson` | accepted | the key is too old, and the queue takes a new one after "not applied" |
| `never_left_is_withdrawn.ndjson` | accepted | a first send that never left makes the request `waiting` again, and the other tab withdraws it |
| `two_turns_at_once_rejected_at_4.ndjson` | rejected at 4 | `takeTurn` with another lock name for each call |
| `send_before_mark_rejected_at_2.ndjson` | rejected at 2 | `claim` without the mark, which is stored after the send. The user withdraws a request that happened |
| `refused_repeat_unasked_rejected_at_10.ndjson` | rejected at 10 | `send` that takes a 4xx for a repeat as a refusal |
| `expired_key_unasked_rejected_at_10.ndjson` | rejected at 10 | `send` that takes an expired key as a refusal |
| `new_key_unasked_rejected_at_7.ndjson` | rejected at 7 | `ask` that takes a new key without a question. The request happens twice |
| `repeat_never_left_rejected_at_9.ndjson` | rejected at 9 | a repeat that never left makes the request `waiting` again |
| `marked_request_withdrawn_rejected_at_3.ndjson` | rejected at 3 | `withdraw` of an uncertain request, which happens afterwards |
| `old_key_repeated_rejected_at_8.ndjson` | rejected at 8 | `claim` that repeats a key older than `repeatForMs` |

The comparison of the key in `RequestList.settle` has no rejected trace. While turns work, no other tab changes the
key of a request that is on its way.

## Limits

- `IsApplied` is honest and answers "unknown" while a send can still arrive. The app and its server owe that.
- `Forget` waits until the key is old and no send with it is on its way. `repeatForMs` must keep that distance.
- One request only. The property tests cover lanes, their order and the clock of the device.
- Requests that repeat by their ID are not modelled. The server recognises them by the ID, whatever the key.
- In the model a key stays old for good, while the real queue sends a key again after a first send that never left,
  with a new start time.
- The traces use Web Locks. The turns inside one process, for a device without Web Locks, write no trace.
