# `@baukit/async`

Promise helpers for web, React Native and Node. The main entry has no dependencies.
`@baukit/async/react` needs React, which is an optional peer.

## Promises

| Helper                           | Use it instead of                                                          |
| -------------------------------- | -------------------------------------------------------------------------- |
| `runInBackground(promise, fail)` | `void promise.then(...)`, which leaves a rejection unhandled               |
| `ignoreFailure(promise, reason)` | `promise.catch(() => undefined)`                                           |
| `retryableOnce(load)`            | `this.loading ??= load()`, which returns a failed load to every later call |
| `createCallQueue()`              | a `previous.then(next)` chain, which stops at the first failed call        |
| `withTimeLimit(work, ms)`        | a `Promise.race` that leaves its timer running                             |
| `createStuckWorkWatch(ms)`       | a limit per caller, which ends a request that others still wait for        |

```ts
import { ignoreFailure, retryableOnce, runInBackground } from '@baukit/async';

const loadSdk = retryableOnce(() => import('./sdk.js'));

runInBackground(
  loadSdk().then((sdk) => sdk.start()),
  () => showError('sdk_unavailable'),
);

await ignoreFailure(database.close(), 'the app is closing');
```

`runInBackground` also reports an error thrown inside the `.then` callback. `loadSdk.reset()`
forgets the current load, for example after a sign-out.

`createCallQueue()` returns a function that runs each call after all earlier ones have settled, and
resolves or rejects with that call's own result.

`withTimeLimit` rejects with a `TimeLimitError` when the time passes. It does not cancel the work and drops its late result, so
the work can still take effect. Pass an `AbortSignal` to work that can stop.

`createStuckWorkWatch` is for an SDK that gives one running request to every caller. The watch it returns
calls `onStuck` when the work of the first call has no answer in time, for example to clear the cache of
the SDK.

`ignoreFailure` resolves to the value, or to `undefined` after a failure. It drops the failure
unless you pass your telemetry client once at startup:

```ts
import { reportIgnoredFailures } from '@baukit/async';

reportIgnoredFailures(telemetry);
```

`telemetry` is the client from `@baukit/telemetry-web` or `@baukit/telemetry-native`. Reports go out
only during a debug session, with `reason` as the component name. They count towards
`maxReportsPerMinute`. Write `reason` as a fixed text without user data.

## Device network state

`trackNetworkConnectivity(Network, onReconnect)` follows `expo-network`, because `navigator.onLine` is
undefined on React Native. `@baukit/api-runtime` exports it too, and `@baukit/sync-client/expo` uses it.

- `isOffline()` is true only while the device reports `isConnected: false`. An unknown state, also
  before the first answer, is not offline.
- `isInternetReachable` says nothing about your own server. On Android it is false whenever the system
  cannot reach its own probe hosts, for example on a network that blocks them or a local network without
  internet. Never use it to stop or delay a request, or to tell the user that the device is offline.
- `onReconnect` runs when the connection comes back, and when internet access comes back on an open
  connection, for example after the login page of a hotel network. The second case runs it at most once
  per 30 seconds. A return within that time is reported at its end if internet access is still there.

## React

Both hooks return a `state` with the status `idle`, `running`, `failed` (with `error`) or `done`
(with `value`). Apps with React Query keep `useQuery` and `useMutation`.

```tsx
import { useAsyncAction, useAsyncData } from '@baukit/async/react';
import { useCallback } from 'react';

function Keys({ ownerId }: { readonly ownerId: string }) {
  const load = useCallback((signal: AbortSignal) => listKeys(ownerId, signal), [ownerId]);
  const keys = useAsyncData(load);
  const create = useAsyncAction(async (name: string) => {
    await createKey(ownerId, name);
    keys.reload();
  });

  if (keys.state.status === 'failed') return <button onClick={keys.reload}>Try again</button>;
  return (
    <>
      <KeyList keys={keys.latest ?? []} />
      <button disabled={create.state.status === 'running'} onClick={() => create.run('cli')}>
        Create key
      </button>
    </>
  );
}
```

- `useAsyncData` loads again when `load` changes, so wrap it in `useCallback`. A new function on
  every render loads forever. It aborts the signal and ignores the answer when `load` changes or the
  component unmounts. `latest` keeps the last value during a reload and after a failed one.
- `useAsyncAction` ignores `run` while an earlier run is pending, so a double tap sends one request.
  `reset` returns to `idle` and drops the result of a pending run. It does not cancel the request.

See the [frontend guide](../../../docs/guide/frontend.md).
