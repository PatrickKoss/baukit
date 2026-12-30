# `@baukit/api-runtime`

Shared client-side behavior for Baukit product APIs: explicit environment selection, bearer-token and request-ID headers, optional W3C trace propagation, normalized errors, safe retries, and a test fetch transport. It works in browsers and React Native and never reads `process.env`.

## Generated client usage

The package wraps `openapi-fetch`; each product continues to own its generated `paths` type.

```ts
import { createApiClient, resolveApiEnvironment } from '@baukit/api-runtime';
import type { paths } from './generated/api.js';

const environment = resolveApiEnvironment('production', {
  development: 'http://localhost:3000',
  production: 'https://api.example.com',
});

export const api = createApiClient<paths>({
  ...environment,
  tokenProvider: async () => session.accessToken ?? null,
  onUnauthorized: async ({ canRetry }) => {
    if (!canRetry) return 'handled';
    const token = await session.accessToken({ forceRefresh: true });
    return token === undefined ? 'handled' : 'retry-once';
  },
});

const { data } = await api.GET('/widgets');
```

If a generated wrapper already creates the client, pass it a configured runtime instead:

```ts
import createClient from 'openapi-fetch';
import { createApiRuntime } from '@baukit/api-runtime';

const runtime = createApiRuntime({
  baseUrl: 'https://api.example.com',
  environment: 'production',
  tokenProvider: getAccessToken,
});

const api = createClient<paths>({ baseUrl: runtime.baseUrl, fetch: runtime.fetch });
```

`tokenProvider` runs for every logical request; the runtime does not cache its result. Every request receives a new UUID in `x-request-id`. Configure `traceparentProvider` only when the product has a tracing implementation, such as `@baukit/telemetry-web` or `@baukit/telemetry-native`. The provider gets the request and `{ requestId }`, the `x-request-id` this attempt sends.

## Unauthorized recovery

`onUnauthorized` remains a notification hook when it returns `void` or `'handled'`: the normalized 401 is thrown as before. Returning `'retry-once'` explicitly asks the runtime to reacquire credentials through `tokenProvider` and replay a preflighted request clone. The hook receives `canRetry: false` when the body cannot be cloned; returning `'retry-once'` then safely falls back to the original 401. Recovery runs at most once, a second 401 stops, and the original `AbortSignal` remains effective during refresh and replay.

Set `onUnauthorizedExhausted` when the product must stop schedulers or move to
a signed-out state after that replay also returns 401. It receives the final
normalized error with `canRetry: false`; observer failures never replace the
API failure. It needs `sessionSubject`, see [hooks that end the session](#hooks-that-end-the-session).

Let the hook reject when it could not renew the token, for example because the sign-in service answered 503
or 429 or did not answer. The caller then gets a `NetworkError` with that error as its `cause`, not the 401,
so an app can keep the local data and try again later. The same goes for a `tokenProvider` that rejects,
before the first send or after the hook returned `'retry-once'`. The message `API credentials could not be renewed`
and the `cause` tell it from an API that cannot be reached. The runtime does not send the request again,
`onUnauthorizedExhausted` does not run, and the failure does not count for the cooldown of the API. Return
`'handled'` when the session is over. After a 401 the caller also gets that 401 when one of the two rejects and `tokenProvider`
then answers `null`, or with the token of another account when `sessionSubject` is set, or when the hook
rejects with `account_changed`. To find that out the runtime calls `tokenProvider` once more after such a
rejection, and a second time when it answers `null`.

With `sessionSubject`, a token that was renewed while the request ran is replayed without a call of
`onUnauthorized`, see [a request stays with its account](#a-request-stays-with-its-account).

A 401 whose error code is `profile_erased` means the backend fenced an erased
profile, so new credentials cannot help. The runtime then skips `onUnauthorized`
and `onUnauthorizedExhausted` and calls `onProfileErased` once. It awaits the
handler and ignores its return value. The request still rejects with the
`ApiError` whose code is `profile_erased`, and a handler failure never replaces it.

### Hooks that end the session

`onProfileErased` and `onUnauthorizedExhausted` need `sessionSubject`, and so does
`onOtherProfileErased` below. Without it a late 401 of account A
would run them after account B signed in, and the hook would end B's session. The combination does not
compile, and a caller without types gets an error when it creates the runtime. An app without accounts
leaves them all out.

End the session first and do everything else afterwards:

```ts
const runtime = createApiRuntime({
  ...environment,
  tokenProvider: async () => (await session.accessToken()) ?? null,
  sessionSubject: () => session.subject,
  onProfileErased: async ({ subject, refusedAccount }) => {
    const erased = { profileId: subject, account: refusedAccount };
    await session.clearSession({ reason: 'profile_erased', erased });
    await removeLocalData(erased);
  },
  onUnauthorizedExhausted: async ({ subject }) => {
    await session.clearSession();
    await stopSchedulers(subject);
  },
});
```

The runtime compares the accounts right before it calls the hook and not again later. If the hook waits for
something else first, another account can sign in meanwhile and lose its session. Work after `clearSession`
uses the account from `context`, not the one that is signed in by then.

### A hook for the data of another profile

A request of account A can still be open when A signs out or B signs in. When its answer is
`profile_erased`, `onProfileErased` doesn't run, because it would end B's session. `onOtherProfileErased`
runs instead, so the app can delete what A left on the device:

```ts
onOtherProfileErased: ({ subject, refusedAccount }) =>
  removeLocalData({ profileId: subject, account: refusedAccount }),
```

- It must keep the session. The runtime calls it whenever it can't prove that the refusal is about the
  current profile. After a token renewal it can be the current profile after all, and the next request then
  runs `onProfileErased`.
- `subject` is what `sessionSubject` returned for the refused request. Use it as `profileId` only when that is
  the ID that names the profile's local data. If `sessionSubject` returns a counter or the `sub` of the token,
  return the confirmed profile ID instead, or keep the profile ID of each request yourself. Otherwise the
  deletion finds nothing, and nothing fails.
- It needs a name: `subject`, `refusedAccount` or both. With neither, no hook runs. One answer never runs
  both hooks.
- It also runs when the caller aborts the request while the runtime compares the accounts, because an app
  often aborts the requests of an account that signs out. The caller gets the abort error. `onProfileErased`
  doesn't run then.
- Several open requests of A call it once each, so the deletion must be safe to repeat.
- The caller gets the same error as without the hook, also when the hook fails.

`ErasedProfileReports` and the option `otherErasures` of `useSessionPersistence` in
`@baukit/data-contracts` connect it to the local data.

This handshake does not make arbitrary mutations safe. Replaying `POST`, `PATCH`, or any write whose outcome may already have committed requires an `Idempotency-Key` the server honors; see [idempotent mutations](#idempotent-mutations) and the [replay-safe mutations protocol](../../../docs/platform/replay-safe-mutations.md). Follow the repository's [integration reliability recipe](../../../docs/platform/integration-reliability.md), [offline replay contract](../../../docs/platform/offline-readiness-contract.md), and [add-endpoint replay/idempotency guidance](../../../agent-skills/skills/baukit-add-endpoint/SKILL.md).

## Unverified display identity hints

`unverifiedDisplayIdentityHintsFromJwt` decodes local JWT claims for display only. It prefers
`name`, then joined `given_name` and `family_name`, `preferred_username`, and `email`. It derives at
most two initials. Invalid tokens and missing claims use product-supplied fallback text.

```ts
import { unverifiedDisplayIdentityHintsFromJwt } from '@baukit/api-runtime';

const hints = unverifiedDisplayIdentityHintsFromJwt(session.accessToken, {
  displayName: 'Local account',
  initials: 'LA',
});
```

The claims have not been verified. Never use these hints for authorization, a storage partition,
analytics identity, cache ownership, or synchronization ownership. Those decisions need the
server-validated subject. Existing web and native helpers can be replaced directly, but products
must keep their fallback copy at the call site.

## Error handling

Non-success responses throw one of three typed errors. Raw fetch/CORS errors are always wrapped.

```ts
import { isApiError, isHttpError, isNetworkError } from '@baukit/api-runtime';

try {
  await api.POST('/widgets', { body: widget });
} catch (error) {
  if (isApiError(error, 'validation_failed')) {
    showValidation(error.details, error.requestId);
  } else if (isNetworkError(error)) {
    showOfflineMessage();
  } else if (isHttpError(error)) {
    reportUnexpectedResponse(error.status, error.requestId);
  } else {
    throw error;
  }
}
```

- `ApiError`: a valid Baukit `{ error: { code, message, requestId, details } }` envelope. For a `429` or `503` with a usable `Retry-After`, `retryAfterMs` is the whole wait the server named, also above `maxRetryAfterMs`. Without one the field is absent.
- `HttpError`: an HTTP failure with a missing or malformed envelope, including non-JSON bodies, such as the page of a proxy. It has the same `retryAfterMs`.
- `NetworkError`: no HTTP response, such as an offline, DNS, fetch, or CORS failure. Aborts set `aborted` to `true`. Also a request whose token could not be renewed, see [unauthorized recovery](#unauthorized-recovery).

The backend `message` is public, safe fallback text. Localized clients should resolve `ApiError.code` plus structured `ApiError.details` through their product catalog and use `ApiError.message` only when that resolution is unavailable. Do not parse the message or use it as a stable localization key.

The sign-in packages throw the `OidcError` of `@baukit/api-runtime/oidc-error`. Import it from `@baukit/auth-web` or `@baukit/auth-native`, which export the same class. `retryable` says that another try can succeed without a new sign-in, so keep the account.

`FailureReports` of `@baukit/api-runtime/failure-reports` is behind `subscribeFailure` of these packages. You need it only in a sign-in client of your own: call `report(cause)` where you turn a failure into a retry, or wrap the work in `watch(promise)`. Give the `OidcError` of a refused request its `status` and the `cause` of `await refusalCause(response)`, which tells the page of a firewall from an answer of the service. `report` is silent about such a page, about a 400 for a code and about a 401 that can mean the end of the session. Call `reportRefusal(error)` when your client knows that a refusal is none of these ends, so its listeners hear about each 4xx but 408, 425 and 429. `FailureReports` tells each distinct failure once, stays silent about the network, an outage and a sign-out, and passes on names, codes, a status and stack frames, never a message.

`uiLocales(locale)` of `@baukit/api-runtime/ui-locales` turns the `locale` function of the sign-in packages into the value of `ui_locales`. It returns `undefined` when the function throws or returns anything but language tags. You need it only in a sign-in client of your own.

## Retry semantics

Retries use exponential backoff with full jitter, capped by `maxDelayMs`. The same request ID is retained across attempts.

| Request/result                             | Default                     | Configurable                                 |
| ------------------------------------------ | --------------------------- | -------------------------------------------- |
| `GET`, `HEAD` + network error              | Retry                       | `maxRetries`, delays, or disable             |
| `GET`, `HEAD` + 502/503/504                | Retry                       | `maxRetries`, delays, or disable             |
| `GET`, `HEAD` + 429/503 with `Retry-After` | Retry after the given delay | No retry above `maxRetryAfterMs` (30 s)      |
| `GET`, `HEAD` + timeout                    | Retry                       | `requestTimeoutMs`                           |
| `OPTIONS`, `PUT`, `DELETE`                 | No retry                    | May be explicitly opted in through `methods` |
| Keyed `POST`, `PATCH`                      | No retry                    | May be explicitly opted in through `methods` |
| Unkeyed `POST`, `PATCH`                    | Never                       | No                                           |
| 4xx other than 429 with `Retry-After`      | Never                       | No                                           |
| Token that could not be renewed            | Never                       | No                                           |
| Abort                                      | Stop immediately            | No                                           |

Defaults are two retries, a 100 ms initial ceiling, and a 2,000 ms maximum ceiling. Use `retry: false` to disable retries. A `POST` or `PATCH` counts as keyed when the request carries the `Idempotency-Key` header (`IDEMPOTENCY_KEY_HEADER`). Every attempt resends the same headers and body, so the server sees one key.

The delay formula is public as `fullJitterBackoffMs(retryIndex, { baseDelayMs, maxDelayMs, random })` in `@baukit/api-runtime/backoff`. It returns a delay between 0 and `min(maxDelayMs, baseDelayMs * 2 ** retryIndex)` and clamps the random sample to `[0, 1]`. That entry imports nothing, so a sync loop or job runner can share the policy without loading the fetch runtime. `@baukit/sync-client`'s scheduler takes it as its retry delay.

## Timeouts and cooldown

Each attempt gets `requestTimeoutMs` (default 30,000 ms, `false` disables it). The timer is linked to
the caller's `AbortSignal`: a timeout rejects with a `NetworkError` whose `aborted` is `false` and whose
message is `API request timed out`, so it is retried like any network error.

The runtime keeps a cooldown per origin and per route. A `429` or `503` with `Retry-After` blocks the
route that answered, as method and path without the query, for that delay, at most
`maxRetryAfterHoldMs` (3,600,000 ms). `maxRetryAfterMs` limits only how long one request waits: with a
longer `Retry-After` it fails at once instead of asking before the server's time. Other routes keep working. A `503` that also has the header
`x-baukit-unavailable-scope` (`UNAVAILABLE_SCOPE_HEADER`) applies to the whole service and blocks the
origin. `baukit-http` sends it for `ApiError::service_wide`. Five consecutive network failures or
timeouts block the origin for 30,000 ms minus up to 20% random jitter. Each further run of failures without a response in between
doubles that time, capped at `maxCooldownMs` (300,000 ms). Any
HTTP response resets the failure count and the doubling, and caller aborts do not count. The open time
and the backoff match the shared vectors in `fixtures/resilience`. A blocked
call rejects with `ApiUnavailableError` and its `retryAt` (epoch milliseconds) without sending a
request. `scope` is `origin` when every route is blocked and `route` when only this one is. Show an
app-wide "unavailable, retrying at HH:MM" for `origin` only, and the normal failure of the action for
`route`. `reason` is `retry-after` when the server asked for the wait and `network` when repeated network
failures started it, so the user can check the connection. When both hold the call, it names the one that
ends last. Use `isApiUnavailableError` to narrow.

An `ApiError` or `HttpError` for a `429` or `503` with `Retry-After` has the wait as `retryAfterMs` and
its end as `retryAt` (epoch milliseconds). `permissionFailure` and `activityFailure` return that time as
the `retryAt` of `unavailable` for a `503`, as they do for a held call.

```ts
createApiFetch({
  ...environment,
  cooldown: {
    networkFailureThreshold: 5,
    networkFailureCooldownMs: 30_000,
    maxCooldownMs: 300_000,
    maxRetryAfterHoldMs: 3_600_000,
    jitterPercent: 20,
  },
  now: Date.now,
});
```

A person who presses "Try again" expects a request. Pass `passNetworkHold: true` for that one call, as an
option of the fetch or of a generated client:

```ts
await client.GET('/items', { passNetworkHold: true });
```

The request goes out although network failures hold the origin. Any response to it ends that hold for every
call. When it fails, the hold neither grows nor ends. A hold from `Retry-After` still rejects without a
request, because the server asked for that wait. Show its `retryAt` next to the button, for example "Try again
at 14:05". Do not set the option for a call that a timer or a loop makes, or the hold protects nothing. If a
wrapper or an `openapi-fetch` middleware builds a new `Request`, hand the option on in the `init`, because a new
`Request` does not carry it.

Pass `cooldown: false` to turn it off. `now` is the clock for cooldowns and `Retry-After` dates. After the
device clock was set back, the next call cuts each hold to its limit from the new time.

Each runtime keeps its own cooldown. To share one between runtimes that call the same API, for
example an app runtime and a separate erasure runtime with different auth handling, create one
`OriginCooldown` and pass it to both. A `Retry-After` seen by either then holds for both. A shared
instance uses its own clock, not the runtime's `now`.

```ts
const cooldown = new OriginCooldown({}, Date.now);
const app = createApiRuntime({ ...environment, cooldown });
const erasure = createApiRuntime({ ...environment, cooldown, retry: false });
```

On React Native, pass the device network state, because `navigator.onLine` is undefined there:

```ts
import * as Network from 'expo-network';
import { OriginCooldown, trackNetworkConnectivity } from '@baukit/api-runtime';

const cooldown = new OriginCooldown({ isOffline: () => connectivity.isOffline() }, Date.now);
const connectivity = trackNetworkConnectivity(Network, () => {
  cooldown.reconnected();
});
```

Failures while `isOffline()` is true do not count, and no state holds back a request. Only
`isConnected: false` is offline. `isInternetReachable` says nothing about your own server: on Android it
is false whenever the system cannot reach its own probe hosts. Never use it to stop or delay a request.
When it goes from false to true, the cooldown from network failures ends early. The
[async README](../async/README.md#device-network-state) has the full rule.

## Idempotent mutations

`@baukit/api-runtime/idempotency` keeps one `Idempotency-Key` per account, operation, and body until the effect is committed or the key expires. The server half is `baukit-http`'s `IdempotencyKeyRule`, and the protocol is [replay-safe mutations](../../../docs/platform/replay-safe-mutations.md).

```ts
import { createApiFetch, IDEMPOTENCY_KEY_HEADER } from '@baukit/api-runtime';
import { createIdempotencyKeyStore, sendIdempotentMutation } from '@baukit/api-runtime/idempotency';

const keys = createIdempotencyKeyStore({ ttlMs: 12 * 60 * 60 * 1000 });
const apiFetch = createApiFetch({
  baseUrl: 'https://api.example.com',
  environment: 'production',
  retry: { methods: ['GET', 'HEAD', 'POST'] },
});

const note = { title: 'Standup' };
await sendIdempotentMutation(
  keys,
  { account: 'user-1', operation: 'createNote', body: note },
  (key) =>
    apiFetch('/notes', {
      method: 'POST',
      headers: { [IDEMPOTENCY_KEY_HEADER]: key, 'content-type': 'application/json' },
      body: JSON.stringify(note),
    }),
);
```

`sendIdempotentMutation` asks the store for the intent's key, calls `send`, and settles the key with the outcome. The store compares intents by canonical JSON, so member order in the body does not matter. `classifyMutationError` and `classifyMutationStatus` decide the outcome:

| Result                                                                                  | Outcome              | Key     |
| --------------------------------------------------------------------------------------- | -------------------- | ------- |
| 2xx                                                                                     | `committed`          | Dropped |
| Network error, abort, 408, 429, 5xx, 409 `idempotency_key_in_progress`, any other throw | `possibly-committed` | Kept    |
| `idempotency_key_reused`, `idempotency_key_expired`                                     | `key-refused`        | Dropped |
| Any other 4xx                                                                           | `not-committed`      | Kept    |

A rejection keeps the key, because it says nothing about another send with the same key: a retry can get a 401 while the first send, whose answer was lost, wrote the row. Keeping it costs nothing. A server that stores a receipt only with an effect has none for the rejected send, so the key still runs once.

A kept key is reused for the same intent until `ttlMs` passes. Keep `ttlMs` plus the slowest request below the time your server remembers a key. After `ttlMs` nobody knows whether the write happened, so the next `keyFor` or `sendIdempotentMutation` rejects once with the code `idempotency_key_expired` and sends nothing. The call after that starts a new write with a new key. `isIdempotencyKeyExpired(error)` recognizes the error, also when a server answers with that code. Load the server's state or ask the user before you send again, and keep the error out of the automatic retries of an outbox.

The error comes also when every send ended with a 4xx, for example when a person sends a rejected form again the next day. The store cannot tell that case apart: `createApiFetch` can repeat a `POST` after a 502, and when the repeat gets a 403, the first try may still have written. After a restart of the app the error can come a second time.

Keys default to `crypto.randomUUID()`. React Native has no global `crypto`, so an app passes `keyFactory: randomUUID` from `expo-crypto`, and without it `keyFor` throws an error that says so. Keys live in memory, so a reload forgets them. Pass `storage`, an `IdempotencyKeyStorage` with `get`, `set`, and `delete` (sync or async), to keep keys in `sessionStorage`, AsyncStorage, or SQLite. Its slot argument is the intent's canonical JSON; store a digest of it when bodies are sensitive.

Calls for the same intent share one key from the first `keyFor` until one of them commits. `settle(intent, key, outcome)` takes the key of the send it reports on, so a late answer never drops the key of a newer intent. A double submit therefore sends two requests with one key, and the server replays the first result or answers 409 `idempotency_key_in_progress`, which keeps the key. This holds while storage is still reading and when storage drops writes, as a full `sessionStorage` does. Stores that share a storage, such as `localStorage` in two tabs, choose the key one after the other under a Web Lock and send the same one. Without Web Locks this holds only inside one JavaScript context, which is the usual case in React Native. After a commit the next intent gets a new key, also while storage is still deleting the old one. The store does not merge the two requests into one; each caller gets its own response. A lookup that fails does not block the next one.

`body` takes any value that JSON carries unchanged, checked against its own type through `JsonCompatible<Body>`. Interfaces without an index signature pass, and so do optional members typed `T | undefined`. A `Date`, a function, or an `unknown` member fails to compile. Members set to `undefined` are left out of the key, as `JSON.stringify` leaves them out of the request.

The Baukit classifier knows `ApiError`, `HttpError`, and `NetworkError`. A product that throws its own API error passes `classifyError` to the store. Return an outcome for the errors the product knows and `undefined` for the rest, which falls through to `classifyMutationError`. `classifyMutationStatus(status, code)` applies the table above, including the codes of the key protocol. A product with its own code for a reused key returns `key-refused` for it, or the store keeps a key that the server will never accept:

```ts
const keys = createIdempotencyKeyStore({
  ttlMs: 12 * 60 * 60 * 1000,
  classifyError: (error) =>
    error instanceof ProductApiError ? classifyMutationStatus(error.status, error.code) : undefined,
});
```

`sendIdempotentMutation` settles a failed send with `store.classifyError(error)`. Code that calls `keyFor` and `settle` directly can call the same method.

`@baukit/data-contracts/revisioned-writes` decides when a document write is resent; this store decides which key it carries. A revisioned `PATCH` with `If-Match` needs no key. A keyed create sent from the queue's write callback puts any expected revision in `body`, so a resend after an unknown outcome maps to the same key.

## Tests

`MockFetch` queues responses, errors, or handlers and records cloned requests:

```ts
const mock = new MockFetch().enqueueJson({ widgets: [] });
const runtime = createApiRuntime({
  baseUrl: 'https://api.example.test',
  environment: 'test',
  fetch: mock.fetch,
});

await runtime.fetch('/widgets');
mock.assertRequest(0, { method: 'GET', url: 'https://api.example.test/widgets' });
mock.assertQueueEmpty();
```

`fakeAccessToken` from `@baukit/api-runtime/testing` builds a JWT with the shape of a real one. `iss`, `iat` and `exp` have defaults, other claims go into the token as they are, and `undefined` leaves a claim out:

```ts
const accessToken = fakeAccessToken({ sub: 'account-a', sid: 'session-1' });
```

`unverifiedTokenAccount` reads `iss`, `sub` and `iat`. A token without them names no account, so the app under test does not find the local data when the server answers `profile_erased`.

The same entry has types for a stand-in server in your tests. `ApiCall<paths>` is a method and a path of your API document, and `SuccessAnswer<paths, Call>` is an answer the document declares for that call. `paths` comes from the file that `openapi-typescript` writes:

```ts
import type { SuccessAnswer } from '@baukit/api-runtime/testing';
import type { paths } from '../../generated/openapi';

const noItems = { status: 200, body: [] } satisfies SuccessAnswer<paths, 'GET /items'>;
```

`ApiAnswer<paths, Call>` also allows a refusal, an answer from the query of the request, and an `UnreadableAnswer`, which breaks the document on purpose.

## Profile and sign-in account deletion

Import `createProfileErasureClient` from `@baukit/api-runtime/erasure`. Pass the
account's immutable subject, an authenticated fetch, and durable
`IdempotencyKeyStorage`. Persist keys separately from tokens. The template
adapters hash the storage slot so it contains no raw subject.

```ts
const erasure = createProfileErasureClient({
  account: subject,
  fetch: runtime.fetch,
  storage: persistedKeys,
});
const receipt = await erasure.erase(signal);
if (receipt.status === 'pending' && receipt.operationId !== null) {
  const operation = await erasure.poll(receipt.operationId, { signal });
}
```

Call `erase` only when a person confirmed the deletion. It passes the hold after network failures. Pass
`passNetworkHold: true` to `poll` for a press on "Check again"; only its first read passes the hold.

`erase` sends `DELETE /me` with `Idempotency-Key`, and `poll` reads `GET /me/erasures/{operationId}`. Pass `routes: { eraseMethod, erasePath, statusPath }` for other routes, for example `{ eraseMethod: 'POST', erasePath: '/v1/me/erasure', statusPath: '/v1/me/erasure/{operationId}' }`; `templateProfileErasureRoutes` holds the defaults. It validates the 200 completed
and 202 pending bodies. A network drop, abort after sending, malformed success
body, or uncertain server error throws `AmbiguousProfileErasureError`. Its code
is compatible with `eraseProductProfile`. Keep the same key for a later retry,
even after a reload. A completed or pending receipt, including 401
`profile_erased`, settles the key as committed and removes it from durable
storage. An uncertain key does not expire on a timer. If key removal fails,
`ProfileErasureKeyCleanupError` carries the committed receipt so callers can
still erase local data and sign out, then report the local cleanup failure.
Give this client the fetch of a runtime without `sessionSubject` and with the
token captured before the deletion, as the auth templates do. With `sessionSubject`, a receipt that arrives
after another account signed in is an ambiguous outcome.
The client releases a key on 409 `erasure_idempotency_conflict`. Other
rejections keep it because an earlier attempt could have committed before a
response was lost.

A 401 `profile_erased` confirms that server profile erasure committed. It returns
pending with a null operation ID because the fence does not prove the sign-in
account is already gone. An ordinary 401 still rejects.

`poll` reads `GET /me/erasures/{operationId}` immediately, then waits 500 ms,
1 second, 2 seconds, and at most 5 seconds between reads. It stops at completed,
failed, or eight reads and returns the last pending state at that limit.
`maxAttempts`, `initialDelayMs`, and `maxDelayMs` can change those bounds. An abort
cancels both the fetch and the backoff timer. A failed operation needs operator
help; clients must not send another deletion to repair it.

The auth templates capture a short-lived access token for this operation before
clearing local authentication. Status checks use that token while the screen
stays open, without refreshing or restoring a signed-out session. A failed
status check does not undo deletion; the server worker continues.

## Account consent

`AccountConsent` keeps the consent of `@baukit/analytics-core` equal to the account's record behind
`/me/consents`, the routes of `baukit-data-subject`.

```ts
import { AccountConsent, consentSubject } from '@baukit/api-runtime/consent';

const consent = new AccountConsent({ analytics, fetch: runtime.fetch, storage, storageKey });

await consent.follow(consentSubject(signedIn, profileId)); // on every sign-in change
await consent.refresh(); // when the app returns to the foreground
await consent.choose('granted');
const { consent: state, notice, loading } = consent.getSnapshot();
```

`storage` is synchronous, like `localStorage`. `subscribe` and `getSnapshot` fit React's
`useSyncExternalStore`. Call `forget(profileId)` after an account is erased.

- Analytics runs for an account only after the API confirmed its grant in this session.
- A refusal applies at once. The device keeps it for that account until the API has it.
- A refusal made before sign-in, or before the API confirmed the account, stays on the device through reload and sign-out. The next confirmed account gets it. A grant made before sign-in is not sent, so the app asks again.
- After a policy change the app asks again and never resends the old answer.
- An app that also stores the choice in its own settings calls `choose` for a refusal first and saves after. If the app closes in between, a refusal that waits for the save is lost. A grant can come after the save.

`notice` tells the UI why to say something: `policy_changed`, `global_privacy_control` or `not_saved`.
`loading` is true until the first read of a signed-in account's choice ends. Show a loading text instead of `state` until then, and for `not_saved` a button that calls `refresh({ passNetworkHold: true })`. Call `refresh()` without it when no person asked. `choose` always passes the hold after network failures.

## API tokens and connected agents

`@baukit/api-runtime/permissions` has no React in it. `createPermissionsClient` calls the routes `/permissions`,
`/api-tokens` and `/agent-grants` of the backend template, and the functions beside it work on a form.

```ts
import {
  createPermissionsClient,
  groupPermissions,
  invalidTokenFields,
  newToken,
  newTokenForm,
  permissionFailure,
  withPermission,
} from '@baukit/api-runtime/permissions';

const client = createPermissionsClient(runtime.fetch);
const known = await client.permissions({ signal });
let form = newTokenForm(known); // read permissions that are on by default, 90 days, no daily limit
form = {
  ...form,
  name: 'Backup',
  writeLimitPerDay: '20',
  permissions: withPermission(known, form.permissions, 'items:write', true),
};
const invalid = invalidTokenFields(known, form); // the fields to mark; create the token only when it is empty
try {
  const { token } = await client.createApiToken(newToken(known, form));
} catch (error) {
  const failure = permissionFailure(error); // { code: 'token_limit_reached', limit: 20 }, ...
}
```

- `token` is the secret, and only this answer holds it. Keep it in the state of the page that shows it. Never put it into storage, a query cache, a URL, a log or an analytics event.
- `groupPermissions(known, held)` puts a scope that the server no longer lists into the group `unknown`. Show it, so that a person can remove it.
- `addedRisks(known, before, selected)` names the added scopes that delete, send, spend or fetch.
- `grantChange(known, grant, form)` builds the whole body of a change, with the old value where the person changed nothing. It holds a daily limit only when the person changed it. `null` removes one.
- A form holds `writeLimitPerDay` and `spendLimitPerDay` as the typed texts, and an empty text is no limit. `newToken` and `grantChange` throw a `RangeError` for a text that `invalidTokenFields` or `invalidGrantFields` names, so a typing mistake never becomes "no limit".
- As soon as a permission with the action `spend` is chosen, `needsSpendLimit` is true and the form needs a daily spending limit. `limitFields(known, credential)` names the limits to show: the one for spending only when the product has such a permission or the credential has the limit.
- A permission with `within`, such as `item`, can be limited to chosen objects of that type. `objectTypes(known, form)` names the types to offer "all" or "only chosen" for. It is empty when no checked permission has `within`.
- `form.objects` holds the choice of each type. Read it with `objectChoice(form, type)` and change it with `withObject(choice, id, chosen)`, which stops at `MAX_CHOSEN_OBJECTS`, 100. "Only chosen" without an object makes the form invalid with the field `resources`, and `newToken` and `grantChange` throw a `RangeError` for it. It never becomes "all".
- `grantChange` holds `resources` only when the person changed the choice. `null` opens the grant to all objects.
- `askFirstChoices(known, form, grant)` names the checked permissions for which the user can choose "ask me first", with the current value. Leave `grant` out for a new token. A new token starts without questions, and a permission that a grant gets starts with one. Put a changed value into `form.askFirst[scope]`. It is empty when `GET /permissions` marks no checked permission with `askable`, or when the grant has no `askFirst`, because then the server cannot keep the choice. A saved question for a permission that `known` does not mark is shown and stays.
- `client.selectableObjects(type, { search, cursor })` reads one page of objects to choose from. `client.chosenObjects(type, ids)` reads the names of the chosen ones, and an object without a name in the answer no longer exists. Keep the names in memory only.
- With a choice, only permissions whose type is limited too work. `isClosedByChoice(known, form, scope)` tells which ones to mark as not available. `newToken` and `grantChange` leave them out, and `usablePermissions(known, form)` names the ones that stay.
- When the last permission of a limited type goes off, its choice goes away with it. `lostChoices(known, form)` names these types. A permission or type that is not in `known` comes from a newer server. Saving keeps both, and a server that disagrees refuses the change. `hasUnknownLimit(known, form)` tells when to say that such a limit applies. With `opensAll` no limit is left and the remaining permissions cover all objects, so always show it.
- `chosenCounts(credential)` counts the chosen objects for a list.
- The client refuses a list of tokens or grants in which `resources` is empty or malformed, so that a limited one never shows as one for all.
- `nextLimitReset()` is the next midnight in UTC, when the daily counts start again. Show it in local time.
- `daily_limit_reached` and `operation_id_reused` come from calls with a token or a grant. A session has no daily limit.
- `credentialState` tells `active`, `expires_soon`, `expired` and `revoked` apart. `expires_soon` starts 7 days before the expiry.
- Each change counts as a press and goes out although network failures hold the origin. Call it only when a person pressed a button. The three lists stay held unless you pass `passNetworkHold: true`.
- After the failure `no_answer` the server may have done the change. Load the list again before another try.

## What agents and tokens ask first

A token or agent can have permissions that need the approval of a person each time.
`@baukit/api-runtime/pending-actions` reads and answers these questions through `/pending-actions` of the backend
template. It has no React in it.

```ts
import {
  askedBy,
  createPendingActionsClient,
  pendingActionFailure,
  pendingActionState,
  shownPendingActions,
} from '@baukit/api-runtime/pending-actions';

const client = createPendingActionsClient(runtime.fetch);
for (const action of shownPendingActions(await client.list({ signal }))) {
  show(
    action.kind,
    action.target?.name,
    askedBy(action, tokens, grants),
    pendingActionState(action),
  );
}
try {
  await client.approve(id);
} catch (error) {
  const failure = pendingActionFailure(error); // { code: 'already_approved' }, ...
}
```

- `target.name` can be text that an agent wrote. Show it as a quote, never as part of your own sentence without quotation marks.
- Do not offer the approval of an action with `outdated: true` or with a `kind` that you have no text for. Offer only the rejection.
- When two devices answer, the first one wins. The other gets `already_approved` or `already_rejected`. `no_longer_waits` means the action expired or the credential lost its access, and `action_outdated` means the object changed after the question.
- After `daily_limit_reached` the action still waits, so the person can approve it after `resetAt`.
- `refusedSend` is set when an approved send did not go out because the credential had lost its access. Its `code` is for logs and not for a person.
- Load the list again after each answer, also after a failure.

## Activity of the account

`@baukit/api-runtime/activity` has no React in it. It reads `GET /me/activity` of the backend template, newest first,
and turns a form into a search.

```ts
import {
  activityFailure,
  activityParts,
  createActivityClient,
  EMPTY_ACTIVITY_FORM,
  firstActivityPosition,
  groupActivityByDay,
  planActivitySearch,
  readActivity,
} from '@baukit/api-runtime/activity';

const client = createActivityClient(runtime.fetch);
const plan = planActivitySearch({ ...EMPTY_ACTIVITY_FORM, text: 'deleted' }, actions, credentials);
if (plan.status === 'ready') {
  try {
    const start = firstActivityPosition(plan.search, timeZone);
    const { entries, next } = await readActivity(client, plan.search, start, { signal });
    for (const { date, entries: ofDay } of groupActivityByDay(entries, timeZone)) {
      show(date, ofDay.map(activityParts));
    }
    // "More entries": readActivity(client, plan.search, next), until `next` is undefined
  } catch (error) {
    const failure = activityFailure(error); // { code: 'no_answer' }, ...
  }
}
```

- `actions` are your action codes with their translated texts and the kind you list them under. `credentials` come from `activityCredentials(tokens, grants)`.
- The text stays on the device. When it is part of the text of an action, the search asks for these actions. Otherwise it asks for the one token or agent with the text in its name. `match` tells which of the two applied, so show it. `several_credentials` and `too_many_actions` need another choice from the person, and `no_match` needs no request.
- One request covers at most 92 days. `readActivity` passes empty parts by itself, so an empty result means that the period has no more entries. After a failure, call it again with the same position.
- `activityParts` returns who did what for one sentence. `answer` is `approved` or `rejected` when a person answered a question about it. An unknown action code stays as it is, so give it a text such as "Other action". Unknown kinds of actors become `other`, and unknown kinds of credentials `me_other_way`.
- Don't store the entries on the device and don't send them to analytics. They are a profile of what a person does.

### Archived activity

With the audit archive the feed keeps 92 days. A backend that mounts the archive routes of `baukit-data-subject`
lets a person ask for older entries. A worker prepares the result, which opens for 7 days.

```ts
import {
  archiveRequestFailure,
  createActivityArchiveClient,
  initialArchivePeriod,
  planArchivePeriod,
  readArchiveResult,
} from '@baukit/api-runtime/activity';

const archive = createActivityArchiveClient(runtime.fetch);
const form = initialArchivePeriod({}, timeZone); // two local days, both included
const plan = planArchivePeriod(form, timeZone);
if (plan.status === 'ready') {
  try {
    await archive.request(plan.period);
  } catch (error) {
    const failure = archiveRequestFailure(error); // { code: 'sign_in_again' }, { code: 'limit', retryAt }, ...
  }
}
const requests = await archive.requests(); // of the last 30 days
const { entries, next } = await readArchiveResult(archive, requests[0].id, undefined);
```

- Read a state with `archiveRequestState`. A state that this version does not know becomes `other`, so the list still shows.
- `nextArchiveCheck(requests)` says after how many milliseconds to load the list again: 30 seconds while a request is queued, otherwise when the first result expires.
- `sign_in_again` means that the last sign-in is older than 15 minutes. Start a new one with `freshLogin: true` in `login` of `@baukit/auth-web` or `signIn` of `@baukit/auth-native`. `already_open` means another request of the account is not finished yet.
- `limit` has the time from which the account can ask again. Keep it on the page: the runtime holds the route for a shorter time and then answers `later`.
- `readArchiveResult` passes over pages without entries. `isArchiveResultGone(error)` is true when the result expired while it was open, so remove its entries from the page.

## Base origin and path

String inputs resolve against `baseUrl`. A path with one leading `/` stays under
the base path: with `https://api.example.test/v1`, `/items` becomes
`https://api.example.test/v1/items`. `//host` and `/\host` are other origins.
The runtime adds `Authorization` and runs `onUnauthorized`, the 401 replay and
`onProfileErased` only for requests whose origin equals the base origin and
whose path is at or under the base path. Other URLs, `Request` inputs included,
go out without the token and their 401s fire no hook.

## A request stays with its account

Pass `sessionSubject` with the subject of the session that `tokenProvider` answers for, or `undefined`
while you don't know it. A confirmed profile ID works as well as the subject of the sign-in session.
The runtime reads it when a request starts, before each send, when an answer arrives and after the caller
read its body. It knows only what
`sessionSubject` and the tokens name. An unset subject means unknown, not another account.

- **`sessionSubject` names another account.** The runtime sends nothing more and rejects with a
  `CodedError` with the code `account_changed`. Check it with `isAccountChangedError(error)`, show a
  translated text and load the data again for the new account. When a 401 led to it, that 401 is the
  error's `cause`.
- **An answer arrives after the switch.** The caller gets `account_changed` instead of the data, and
  instead of an `ApiError` or `HttpError`, which is then the `cause`. The server can have done the request,
  so `classifyMutationError` keeps the idempotency key. The same goes for a body that the caller reads
  later with `json()`, `text()` or another reader of the response or its clone. After a sign-out the
  subject is unset, so the answer to the sign-out or the deletion still arrives.
- **What the runtime can't check.** A stream that you read from `response.body` yourself, and anything your
  code does after it has the data. Abort such work when the account changes, or store its result under the
  account that asked. An answer that arrives while the subject is unset reaches its caller too, so keep the
  account in every cache key. Requests to other origins and calls that bypass the runtime are not checked.
- **A 401 arrives.** The runtime calls `tokenProvider` again, a second time when it answers none, and
  compares the unverified `sub` of its token with the one of the refused token. When they differ, no hook
  runs and the caller gets `account_changed`. When they are equal, `onUnauthorized` runs, also while the
  subject is unset. So a renewal that unsets the subject until the profile is confirmed again doesn't cost
  the recovery. When a token is opaque, the subject must be what it was at the start. Otherwise no hook
  runs and the caller gets the 401.
- **The token was renewed while the request ran.** The provider then answers with another token of the
  same `sub`. The runtime replays the request with that token and doesn't call `onUnauthorized`, so one
  401 costs one refresh. If the server refuses that token as well, `onUnauthorizedExhausted` runs, as
  after any other replay. Without that hook, the next request asks `onUnauthorized`.
- **A replay after a 401.** The runtime compares the `sub` of the old and the new token again, whatever
  `sessionSubject` says. When a token is opaque or there is no new token, both subjects must be set and
  equal. Otherwise the caller gets the 401. A request that went out without a token is not repeated with
  one. If your access tokens are opaque, keep the subject set over a refresh. With session cookies and no
  `tokenProvider` there is no token to compare, so a 401 is replayed only while the subject is set and the
  same as at the start.
- **A hook that ends the session.** `onProfileErased` and `onUnauthorizedExhausted` run only when the
  401 is about the current session, or nobody is signed in. The current session counts as the same when
  its token is the refused one or names the same `sub`. With opaque tokens both subjects must be set and
  equal. With renewed opaque tokens and an unset subject neither hook runs, because it could sign out
  another account. The caller still gets the 401, and the next request with the current token decides.
  For `profile_erased`, `onOtherProfileErased` runs instead when the refused request has a name.
- **Which account was erased.** `onProfileErased` gets the subject the request started with. It runs only
  when that subject was still set when the 401 arrived. The check after the 401 can then renew the token
  or find its refresh rejected, which unsets the subject, and the hook still runs. It doesn't run when the
  subject changed or was unset before the 401 arrived, because another account or a new profile can have
  been confirmed since then. `onOtherProfileErased` runs then. Whether the current session ends is up to
  the next request of the current profile.
  `context.refusedAccount` holds the account of the refused token, unless the token is opaque. Pass both on
  as `erased` of `clearSession()`, and the local data of another profile stays:
  `{ profileId: subject, account: refusedAccount }`. `ClearSessionOptions` requires `erased` with the reason
  `profile_erased`. Only the refused request knows who was erased, because another person can be signed in by
  the time `clearSession()` runs.
- **The first profile request can miss the erasure.** It starts with an unset subject, so the hook runs
  with `subject: undefined`, and only while `tokenProvider` still answers with the refused token, or with
  none when the request had none. When the token was renewed during that request, `onOtherProfileErased`
  runs with `refusedAccount` only. The next request with the new token runs `onProfileErased`.
- **A replay that cannot go out because its new token is missing.** The credentials are exhausted, so
  `onUnauthorizedExhausted` runs under the same rule.

A 401 with the code `profile_erased` always reaches the caller as an `ApiError`, also after a switch.

**This protection needs the option.** Without `sessionSubject` the runtime cannot tell accounts
apart. A request of account A that gets a 401 while account B signs in is then sent again with the
token of B, and a `POST` writes A's body into B's account. `onUnauthorized` runs there too, so it must not
end the session without a check of its own. The two hooks that exist to end a session
[do not compile without the option](#hooks-that-end-the-session).

Code that must not run without the option asks for an `AccountBoundFetch`. `createApiRuntime` and
`createApiFetch` return it when you pass `sessionSubject`, and a `fetch` without it does not compile there.

`sessionSubject` must change or become unset in the same tick as the token. A value that React state or
an effect sets later leaves a gap in which the old subject goes with the new token. In that gap a request
that needs no replay is not stopped, and with opaque tokens a replay is not stopped either. Read the
subject from the session client itself, as the generated apps do.

What stays open:

- A request that starts after the switch belongs to the new account, whatever screen started it. A
  component of A that is still mounted and saves then writes into B's account. Give each account its own
  session with `createAccountSession` from `@baukit/auth-native`, and unmount the screens of the old one.
- While the subject is unset or lags, the runtime cannot check the first token of a request.
  `tokenProvider` must answer for the session it was asked in, or with `null`. `NativeOidcClient`,
  `BrowserSessionClient`, `ClerkWebClient` and `WorkOsWebClient` do.
- `tokenProvider` can answer `null` for a call that a switch interrupted. After a 401 the runtime
  therefore asks a second time and takes a second `null` as "nobody is signed in". Two switches in a row
  can interrupt both calls, and an ending hook then runs in the newest session.
- The runtime compares subjects, not sessions. A request that waits while A signs out and in again goes
  out with A's new token.

### Work that was stored for one account

The runtime binds a request to the account that is signed in when the request starts. A request that waited on
the device belongs to the account that stored it. Pass that account with the call:

```ts
const account = { subject: profileId, tokenSubject: unverifiedTokenAccount(token)?.subject };

await apiFetch('/notes', { method: 'POST', body, expectedAccount: account });
```

Before each send, `sessionSubject` must return `subject`, and the `sub` of the token that goes out must equal
`tokenSubject`. Otherwise the call rejects with `account_changed`. The runtime compares both, because
`sessionSubject` can still name the old account when the token already belongs to the next one. Set
`tokenSubject` to `undefined` for opaque tokens and cookie sessions. A runtime without `sessionSubject`, and a
session that names nobody, reject too.

`requestsSent(error)` tells how often the failed call reached the transport. 0 proves that nothing left the
device. With 2 or more, an earlier try can have worked although the last one got a 4xx. `undefined` means that
the error does not come from a call of this package, for example an error while reading the body. The class of
an error is no such proof, because a cooldown can also refuse the second try of a call.
[The request queue](../sync-client/README.md#request-queue) builds on both.
