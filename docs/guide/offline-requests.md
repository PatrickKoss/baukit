# Send single requests later

`@baukit/sync-client/requests` keeps requests on the device until the server has done them. Use it for an app
that must accept a write without a connection and does not sync rows, for example a form, a vote or a check-in.
For synced rows use the outbox of [data and sync](data-and-sync.md). For one document that the user edits in
place use `createRevisionedWriteQueue` from `@baukit/data-contracts/revisioned-writes`.

Each request has one effect on the server, also after a crash, a lost answer or a second open tab. This needs a
server that accepts [idempotency keys](../platform/replay-safe-mutations.md) on the route.

The body of a request lies in the storage of the device in plain text until the request leaves the list. Do not
queue a password, a token or anything else that may not lie there.

## Create the queue

The entry needs `@baukit/api-runtime` and `@baukit/data-contracts`, which are optional peers of
`@baukit/sync-client`. Give the queue the open store of the account's partition. It writes only
`keyValues` entries that start with `baukit.requests/`, so the schema of the store stays as it is.

```ts
import { createApiFetch, IDEMPOTENCY_KEY_HEADER } from '@baukit/api-runtime';
import { SyncScheduler } from '@baukit/sync-client';
import { createRequestQueue, type RequestKind } from '@baukit/sync-client/requests';

interface Note {
  readonly text: string;
}

const note: RequestKind<Note> = {
  version: 1,
  decode: (value) => (isNote(value) ? value : undefined),
  send: async ({ id, body }, { key, signal, account }) => {
    await apiFetch(`/notes/${id}`, {
      method: 'PUT',
      headers: { [IDEMPOTENCY_KEY_HEADER]: key, 'content-type': 'application/json' },
      body: JSON.stringify(body),
      signal,
      expectedAccount: account,
    });
  },
  isApplied: async ({ id }, { signal, account }) => {
    const answer = await apiFetch(`/notes/${id}/state`, { signal, expectedAccount: account });
    return readAppliedAnswer(await answer.json());
  },
  onSent: () => reloadNotes(),
};

const queue = createRequestQueue<{ note: Note }>({
  storage: store,
  partition: storeName,
  account: { subject: profileId, tokenSubject },
  currentSubject: sessionSubject,
  kinds: { note },
  repeatForMs: 25 * DAY_MS,
});
const scheduler = new SyncScheduler(() => queue.run(), environment);

const id = await queue.add({ kind: 'note', body: { text: 'Hello' } });
void scheduler.trigger();
void scheduler.requestFollowUp();
```

`apiFetch` comes from `createApiFetch`. Let its errors through in `send` and `isApplied`. The queue reads from
them whether the server refused the request, and with `requestsSent` whether it left the device at all. An error
of another type counts as unclear, and the queue sends the request again with the same key.

React Native has no `crypto.randomUUID`. Pass `keyFactory: randomUUID` from `expo-crypto` there.

`add` rejects with the `StorageError` code `storage_quota_exceeded` when the device has no space left. Nothing is
stored then, so keep the form open.

It rejects with `request_body_invalid` when `decode` does not accept the body or the body is no JSON, which is a
fault in your code. It rejects with `request_queue_unreadable` when the list itself cannot be read, see below.

## Two ways to be sure

A key is good for a limited time. After it the queue must learn in another way whether the server has done the
request. Each kind picks one way.

**`isApplied`.** The queue asks your code, and your code asks the server. Answer `applied`, `not-applied` or
`unknown`. After `not-applied` the request goes out with a new key. Answer `unknown` when the server may still
work on the first attempt. The time limit of the queue ends the wait of the device, not the work of the server.

**`repeatable: 'by-id'`.** The server keeps the ID of the request for ever, for example as the primary key of the
row. The queue then sends the request again without a question, with a new key once the old one is of no use.
`send` must treat the answer "this ID already exists" as success. Any other 4xx marks the request as refused,
although an earlier attempt may have worked.

`isApplied` also gets `lastAttemptAgeMs`, the time since the last `send`. It is `undefined` when the device clock
was set back since then. When the clock was set forward the number is too large, and the queue cannot notice
that. So let the server decide where you can. Answer `not-applied` by the age alone only when a second effect
does no harm.

## Set the time of a key

`repeatForMs` says how long the queue repeats a request with its first key, counted from the first attempt. The
time a request waited before that does not count. Let it end before the `forget_at` of the server, less one
minute and your slowest request. With the default retention of 31 days, 25 days leave room for a clock that is
wrong. The reason is in [expiry and cleanup](../platform/replay-safe-mutations.md#expiry-and-cleanup).

The queue stores the latest time it has seen. When the clock is set back by more than a minute, it stops trusting
the age of each request and takes the way of its kind. One gap stays. A clock that is set back while the app is
closed for longer than the setback looks normal, and the age is then too small by the setback.

## Wait for the outcome

`addAndSend` takes the same request as `add`, stores it the same way, and then tries it once. Use it for a form
that wants to show the answer of the server.

```ts
const outcome = await queue.addAndSend({ kind: 'note', body: { text: 'Hello' }, signal });
if (outcome.name === 'refused') showError(outcome.error);
if (outcome.name === 'kept') {
  showWaiting();
  void scheduler.trigger();
  void scheduler.requestFollowUp();
}
```

| Outcome | Meaning |
|---|---|
| `sent` | The server has done it. `result` is what `send` returned, or `undefined` when `isApplied` or another tab said so. |
| `refused` | The server refused it. `error` is what `send` rejected with. The request stays in the list as `refused`. |
| `kept` | Nobody knows that the server has done it. No connection, a 401, 408, 429 or 5xx, a held lane, an abort, or another tab. |

It rejects only when `add` would, and then nothing is stored. Requests ahead in the same lane go out first. Other
lanes get no turn. It does not wait for a retry delay of the scheduler. It hides why a request was kept, and the
scheduler learns that from its next run.

`signal` ends the wait with `kept`. It does not stop a request that already left, so do not read `kept` as "not
sent". To take the request back, call `withdraw`, which tells you whether that was still possible.

Only one run works on a partition at a time. If a run of the same queue is active, `addAndSend` waits for it and
tells the true outcome, even when that run sends the request. The run may be busy with another lane, so pass a
`signal` when the user must not wait. Behind another tab it waits 10 seconds, or up to 20 when a run of its own
queue ended during the wait. The other tab reports a request that it sent, without the result. A request that
the other tab refused is `kept` here, and the snapshot shows it as `refused`.

`onSent` is called before `addAndSend` resolves with `sent`. The queue does not wait for it, so a slow or failing
`onSent` changes nothing about the outcome. When another tab sent the request, `onSent` ran in that tab. `sent` then
comes without a result, and nothing says which of the two was first.

## Show the list

`getSnapshot` and `subscribe` fit `useSyncExternalStore`. The snapshot is `loading` until the storage was read.
Do not show an empty list before that.

| State | Meaning | What the user can do |
|---|---|---|
| `waiting` | Never sent, or certainly not received. | `withdraw` |
| `uncertain` | The server may have done it. The next run sends it with the same key. | Wait |
| `refused` | The server refused it, with `status` and `code`. | `discard`, and enter it again |
| `unknown` | `isApplied` could not tell. `cause` says why the queue had to ask. | Wait, or `discard` |
| `unreadable` | Damaged, or stored by a newer version of the app. | Update the app, or `discard` |

`withdraw` returns false when the server may have the request. Then nothing was removed, so tell the user that
the request is on its way. Both calls take `{ lane: true }`, which removes the request and all behind it in its
lane in one transaction. If the request itself may not go, nothing goes.

The snapshot is `unreadable` when the list itself cannot be read. No request can be added or sent then. `reason`
says why:

- `damaged`: nobody can read the list again. `startOver()` deletes it with all its requests, and the queue works
  again. The unsent requests are lost, so ask the person first.
- `newer`: a newer version of the app stored the list. Tell the person to update. `startOver()` returns false.
- `storage`: the storage failed. This says nothing about the list, and a later read can work.

`startOver()` looks at the list again before it deletes. It changes nothing when the list is readable.

## Order and lanes

Requests of one `lane` go out one after another, in the order of the `add` calls. A request that waits, is
refused, unknown or unreadable holds its lane, and the other lanes go on. Requests without a lane share one.
Give independent things a lane each, such as the ID of the record.

## When a run ends and when the next one starts

One run goes through all lanes. No connection, a 401, a 408, a 429 or another account ends the run. A 5xx ends
only its lane. A run that finds only refused and unknown requests resolves, so the scheduler does not repeat it.

The queue has no backoff of its own. `run` rejects with an error that `SyncScheduler` knows. When several lanes
fail, it is the error with the earliest time, so a long wait in one lane does not delay another. The cooldown of
`@baukit/api-runtime` refuses a request to a route whose 429 or 503 named a `Retry-After`, until that time or for
one hour at most. Leave the cooldown on. Without it, or with another HTTP client, a lane can ask its server too
early.

Two limits of the scheduler matter here. The default delay waits 60 seconds at most, also when `Retry-After` is
longer. After five retries it stops until the next trigger. Triggers are the start, the foreground, a new
connection, the interval and your own calls. If a request must go out at a later time, call `scheduler.trigger()`
then.

After `add` call both `trigger()` and `requestFollowUp()`. What they do depends on the scheduler:

| Scheduler | `trigger()` | `requestFollowUp()` | Both |
|---|---|---|---|
| Idle | Starts a run | Starts a run | One run |
| During a run | Joins the run | Starts one more run after it | One more run after it |
| Waits to try again | Ends the wait and runs | Does not end the wait | Ends the wait, one run |

When the active run fails, the next run comes only after the retry delay, whichever you called.

Every run asks `isApplied` again for each `unknown` request at the head of its lane. If you know when the answer
will be better, reject in `isApplied` with a `SyncRateLimitError` that carries the time. The request keeps its
state, its lane ends, and the scheduler gets the time, with the limits above.

`onSent` runs at most once, after the request left the list. A crash can skip it. Use it to load a view again,
not to store something that must not be lost.

## Accounts, sign-out and deletion

A queue belongs to one account. Before each send the API runtime compares two things with `account`: the value of
`sessionSubject`, and the `sub` of the token that goes out. On a mismatch the request stays on the device and the
run ends.

The second comparison is there because `sessionSubject` can lag behind the token. When it returns the profile
that `/me` confirmed, it names the old account for a moment after another person signed in. Store
`unverifiedTokenAccount(token)?.subject` with the partition and pass it as `tokenSubject`. Pass `undefined` for
opaque tokens and cookie sessions. Then only `sessionSubject` counts, so it must change before the session does.

Requests that wait are unsent changes. Count them where the partitions are managed:

```ts
import { countUnsentRequests } from '@baukit/sync-client/requests';

countUnsentChanges: (context) => withStore(context, (store) => countUnsentRequests(store)),
```

It counts refused, unknown and unreadable requests too, and rejects when it cannot read the list. Do not read a
failure as zero, or the partition of a signed-out account can go with requests in it. Pass the open store when
there is one, because a second connection can lock the first out. If the app also has a row outbox, add both
numbers.

Deleting the account deletes the partition and the requests with it. Call `queue.close()` before you close or
delete the store.

## Several tabs

One tab sends at a time, under a Web Lock with the name of the partition. Another tab waits and takes over what
is left, also when the first one closes in the middle. Web Locks need a secure context. Without them, as in
React Native, the queue takes turns inside one process only. Open one app process per store there.

## Test it

Run the shared cases against your storage. They crash the app after each step, lose answers, change the clock
and count the effects on a fake server.

```ts
import { createRequestQueueConformanceTests } from '@baukit/sync-client/requests/conformance';

for (const testCase of createRequestQueueConformanceTests(adapter)) {
  it(testCase.name, testCase.run);
}
```

`adapter.createDevice` returns a device with `open`, which opens the store of a partition, and `erase`, which
deletes it. Test your own `send`, `decode` and `isApplied` against your server.
