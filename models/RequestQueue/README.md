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
| `HearRefusal`, `Ask` | `RequestSender.send` and `ask`, with the answer of `isApplied` |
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
| `RequestQueue_new_key_in_doubt_current.cfg` | violation of `AtMostOneEffect`: the queue takes a new key while a send with the old one can still arrive |

## Limits

- `IsApplied` is honest and answers "unknown" while a send can still arrive. The app and its server owe that.
- `Forget` waits until the key is old and no send with it is on its way. `repeatForMs` must keep that distance.
- One request only. The property tests cover lanes, their order and the clock of the device.
- Requests that repeat by their ID are not modelled. The server recognises them by the ID, whatever the key.
- No trace spec reads runs of the real code. `requests-send.property.test.ts` runs two queues on one storage, and
  `requests.property.test.ts` runs crashes, lost answers and wrong clocks.
