# M-17 IdempotencyLifecycle

One idempotency key from the moment a client chooses it until the server forgets it. Tabs of one browser send
the same write, answers get lost, requests arrive late, and the server purges old receipts.

## The protocol

1. The client asks for the key of a write. It takes the stored one or creates one, in a turn that no other tab
   can interrupt.
2. The server applies the effect and stores the receipt in one transaction. A repeat gets the stored answer.
   A rejected request leaves nothing.
3. After a success, or when the server refuses the key, the client drops exactly this key. After anything
   else it keeps the key and sends it again.
4. The purge clears the answer first. The row then refuses the key, until no client can still send it.
5. A key that is older than the client's `ttlMs` while its write is in doubt fails once with an error. The
   call after that starts a new write.

## What maps to what

| Model | Code |
|---|---|
| `Look`, `TakeStored`, `Mint`, `Warn` | `keyFor` of `createIdempotencyKeyStore`, inside `takeSlotTurn` |
| `Send`, `GiveUp`, `Hear` | `sendIdempotentMutation`. `GiveUp` is every outcome that is `possibly-committed` |
| `ended`, `Delete` | the keys `settle` never hands out again, and the deletion that runs behind the answer |
| `Expire` | the key passes `ttlMs` |
| `Commit`, `Replay`, `Refuse`, `Reject` | `IdempotencyReceipts::claim` and `finish` in the handler's transaction |
| `ClearAnswer`, `Forget` | `purge_idempotency_answers` and `purge_idempotency_receipts` |
| `intent` | how many writes the user of a tab has finished or given up |

## Invariants

- `OneIntentOneEffect`: a write happens at most once, however often it is sent. A write that ended with an
  error for its key counts as ended, and what the user does then is a new write.
- `NewIntentNotSwallowed`: a new write never gets a key that ended before, and with it an old answer.
- `TabsShareTheKey`: tabs that want the same write at the same time send the same key.

## Configs

| Config | Expect |
|---|---|
| `IdempotencyLifecycle.cfg` | pass, two tabs |
| `IdempotencyLifecycle_reload_fixed.cfg` | pass, one tab that can lose its memory |
| `IdempotencyLifecycle_shared_settle_current.cfg` | violation of `OneIntentOneEffect`: any answer drops the key of the write, so a rejected send takes it from a send whose answer was lost |
| `IdempotencyLifecycle_async_delete_current.cfg` | violation of `NewIntentNotSwallowed`: the next write reads the key before the storage deleted it |
| `IdempotencyLifecycle_two_tabs_current.cfg` | violation of `TabsShareTheKey`: two tabs read the empty storage and both create a key |
| `IdempotencyLifecycle_no_refusal_current.cfg` | violation of `OneIntentOneEffect`: the purge deletes the receipt while a client still retries |
| `IdempotencyLifecycle_two_transactions_current.cfg` | violation of `OneIntentOneEffect`: a crash between effect and receipt |
| `IdempotencyLifecycle_silent_expiry_current.cfg` | violation of `OneIntentOneEffect`: a key in doubt runs out and the client takes a new one without a word |

## Limits

- `Forget` waits until the key is older than `ttlMs` and no request with it is on its way. The code has no such
  check. The product keeps `ttlMs` plus the slowest request below both retentions together.
- Two tabs that want the same write count as one write. One success answers both.
- With two tabs no tab reloads. When tab B finished the write and tab A reloads after a lost answer, A no longer
  has the key and writes again.
- A tab reloads only after its deletions ended. When storage never deletes a key and the tab reloads, the
  next equal write gets the old answer until the key passes `ttlMs`.
- Another body under a used key is not modelled. The receipt store compares the fingerprint first.
- The erasure of an owner is not modelled. The tests of the store cover a claim that runs during it.

## Trace validation

`idempotency-trace.property.test.ts` in `@baukit/api-runtime` runs the real key store in two tabs on one slow
storage. A stand-in plays the server with receipts, lost answers, rejections and purges.

| Golden | Verdict |
|---|---|
| `retry_after_rejection.ndjson` | accepted |
| `late_retry_is_refused.ndjson` | accepted |
| `rejection_drops_the_key_rejected_at_8.ndjson` | rejected at the second key. The first send committed, its answer was lost, and a rejected send took the key away |
