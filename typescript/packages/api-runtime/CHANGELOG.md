# @baukit/api-runtime

## [Unreleased]

## 0.56.0

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.56.0
  - @baukit/localization-core@0.56.0
  - @baukit/type-guards@0.56.0

## 0.55.0

### Added

- `@baukit/api-runtime/testing` exports `ApiCall`, `SuccessAnswer`, `SuccessBody`, `ApiAnswer`, `RefusalAnswer` and `UnreadableAnswer`. They type the answers of a stand-in server with the `paths` that openapi-typescript writes, so a test stops compiling when its answer no longer fits the API document.
- `ApiRequestInit.expectedAccount` (`ExpectedAccount`) binds a stored request to one account and fails with `account_changed` if the session or token belongs to another account. `requestsSent(error)` reports how many send attempts were made before the error.
- Exports `./errors` and `./token-account` hold the error classes and the reader of an access token without `openapi-fetch`.
- `@baukit/api-runtime/failure-reports` exports `FailureReports`, `notJson` and `refusalCause` for sign-in clients of your own.
- `OidcErrorCode` has the new value `invalid_logout_response`. It is only reported, never thrown.
- `FailureReports.reportRefusal(error)` reports a refused request whatever its body is, for a client that knows that the session did not end. `report` now also tells about a 401 on a request that can't end a session.

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.55.0
  - @baukit/localization-core@0.55.0
  - @baukit/type-guards@0.55.0

## 0.54.0

### Breaking

- With `sessionSubject`, an API answer that arrives after another account signed in rejects with `account_changed`, whether it succeeded or failed, including a later body read through the response or its clone. A failed answer is attached as `cause`.
- `invalidTokenFields`, `invalidGrantFields`, `newToken`, `grantChange` and `isGrantChanged` take the list of known permissions as their first argument.
- `newTokenForm` returns a `TokenForm`, and `TokenForm` and `GrantForm` have the fields `objects` and `askFirst`. `newTokenForm` and `grantForm` fill them.
- `PermissionFailure` adds `daily_limit_reached` and `operation_id_reused`, and `PermissionField` adds `writeLimitPerDay`, `spendLimitPerDay` and `resources`.

### Added

- `OidcError` takes a `cause`, an `OidcError` or a `SyntaxError` that explains it.
- Daily write and spend limits on credentials and forms: `writeLimitPerDay`, `spendLimitPerDay`, `newToken`, `limitFields`, `needsSpendLimit`, `nextLimitReset`, `limitResetAt`, `MAX_DAILY_LIMIT` and types `TokenForm`, `LimitTexts` and `LimitField`.
- Chosen objects for tokens and assistants: `within` on permissions, `resources` on tokens and grants, `selectableObjects` and `chosenObjects` on the client, and `hasUnknownLimit` so forms preserve limits and permissions from a newer server.
- `Permission.askable`, `askFirst` on credentials, `NewApiToken` and `AgentGrantChange`, and `askFirstChoices` for forms that let a person choose which permissions ask first.
- Export `./pending-actions` for pending action requests.
- Activity entries carry `decision` and `answer`, and `./activity` adds client functions and guards for archived activity requests.
- `ApiUnavailableError.reason` (`'retry-after'` or `'network'`, type `UnavailableReason`) and `retryAt` on `ApiError` and `HttpError`, returned by `permissionFailure` and `activityFailure` for a 503 with `Retry-After`.

### Fixed

- The permissions client sends changes to API tokens and agent grants while network failures hold the origin. Lists stay held unless the caller passes `passNetworkHold`.

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.54.0
  - @baukit/localization-core@0.54.0
  - @baukit/type-guards@0.54.0

## 0.53.0

### Added

- `@baukit/api-runtime/activity` reads what happened in the account from `GET /me/activity`: a client with a checked answer, a form with period, kind, "done by" and a text that stays on the device, the way through periods longer than 92 days, groups by local day, and the parts of a sentence for each entry. The package now depends on `@baukit/localization-core`.
- `fakeAccessToken` from `@baukit/api-runtime/testing` builds a sign-in token for tests with `iss`, `iat`, `exp` and a signature as long as a real one. A short token without `iss` and `iat` names no account, so a test with it never reached the code that finds the data of an erased profile.
- `passNetworkHold: true` as an option of one request sends it although network failures hold the origin, so a press on "Try again" reaches the server. A response ends the hold, a failure does not lengthen it, and a hold from `Retry-After` still rejects. Before, every press failed without a request for up to `maxCooldownMs` after the connection was back.
- `AccountConsent.refresh({ passNetworkHold: true })` and `poll(id, { passNetworkHold: true })` of the profile erasure client, for a button that a person presses. Only the first read of a `poll` passes the hold. `choose` of `AccountConsent` and `erase` always pass it, because a person decides both.
- `OriginCooldown.retryAfterUntil(origin, route?)` returns only the hold from `Retry-After`, and `OriginCooldown.reconnected(origin)` drops the network failures of one origin.
- The type `ApiRequestInit`, the second parameter of `FetchImplementation`. A `fetch` of your own that takes a `RequestInit` still fits. Hand its `init` on, or the option gets lost.
- `@baukit/api-runtime/ui-locales` with `uiLocales(locale)`, which both sign-in packages use to send the language of the app.
- `@baukit/api-runtime/permissions`, the form model for a page about API tokens and connected assistants. `createPermissionsClient(fetch)` reads and changes them and checks every answer. The other functions build the forms, name invalid fields, group the permissions, list the risky ones that a change adds, and say whether access is active, expired or revoked. `permissionFailure(error)` returns a code for a translated text. Its code `no_answer` also covers a 502, a 504 and an answer to a change that cannot be read, because the server may have made the change.
- `ApiError.retryAfterMs` and `HttpError.retryAfterMs`, the whole wait that the `Retry-After` of a `429` or `503` named, also above `maxRetryAfterMs`. It is absent without a usable header. Before, an app had to read the header itself to tell a person when to try again. `normalizeResponseError` takes the time of the answer as an optional second argument.

### Fixed

- `variantCacheVersion` names a Metro cache for every build, not only with `APP_VARIANT`. Metro keeps the `EXPO_PUBLIC_*` values inside its cached modules, so a build after a change of the API or sign-in host could still carry the old host. The function also takes the public app config as an optional second argument, because Expo puts the config into the web bundle and caches it the same way.
- `new OidcError(...)` works in code that Babel compiles to ES5 classes, as Jest does with `jest-expo`. With `@babel/runtime` 7.29.14 or older it threw `TypeError: Cannot call a class as a function`, so `instanceof OidcError` was false for the caught error. Remove a `transform` with `engine: 'hermes'` from your Jest configuration if you added it for this.
- A device clock that is set back no longer keeps an origin or a route blocked for the size of the jump. The next call cuts each hold to `maxRetryAfterHoldMs` or `maxCooldownMs` from the new time.

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.53.0
  - @baukit/localization-core@0.53.0
  - @baukit/type-guards@0.53.0

## 0.52.0

### Changed

- `onProfileErased` and `onUnauthorizedExhausted` need `sessionSubject`. Without it a late 401 of one account ran them after another account signed in, so the hook could end that session and remove its local data. The combination no longer compiles, and `createApiRuntime`, `createApiFetch` and `createApiClient` throw for a caller without types. `ApiRuntimeOptions` is now a union type, so an interface cannot extend it. Write `ApiRuntimeOptions & { ... }`.
- Breaking: `ClearSessionOptions` is a union that requires `erased` with the reason `profile_erased`. An interface can no longer extend it.
- Idempotency keys: a rejected send no longer drops the key of its intent. Before, a 4xx for one send took the key away from another send of the same intent whose answer was lost, and the retry could repeat the effect. The store now drops a key only after a commit and when the server refuses the key itself. For that there is a fourth outcome, `key-refused`, which `classifyMutationStatus` and `classifyMutationError` return for the code `idempotency_key_reused`. If your code compares outcomes, add it. A `classifyError` of your own must return it for your code of a reused key.
- `IdempotencyKeyStore.settle` takes the key of the send as its second argument: `settle(intent, key, outcome)`. A late answer no longer drops the key of a newer intent. `sendIdempotentMutation` passes it for you.
- A key that is older than `ttlMs` while no send with it is known to have succeeded is no longer replaced in silence. `keyFor` and `sendIdempotentMutation` reject once with the code `idempotency_key_expired`, and the next call starts with a new key. The error comes also when every send was rejected, because a rejected send can hide an earlier try. A server answer with the same code counts as `key-refused`. `isIdempotencyKeyExpired(error)` recognizes both. The write may have happened, so do not repeat it without a look at the server's state or a question to the user. Before, the retry with the new key could apply the effect twice.
- `sendIdempotentMutation` returns the answer without waiting until storage deleted the key, and a failed deletion no longer turns a committed write into an error. `reportIgnoredFailures` receives the failure.
- When `onUnauthorized` rejects, the caller gets a `NetworkError` with that error as its `cause`. Before, the error was dropped and the caller got the 401, so a failed token renewal looked like a refusal. The same goes for a `tokenProvider` that rejects, before the first send or after the hook returned `'retry-once'`. The message of that error is `API credentials could not be renewed`, and `aborted` is `false` also when the sign-in service ran into a time limit. Before, a failure before the first send had the message of an API that cannot be reached, or passed on a `NetworkError` of the provider. The request is not sent again and `onUnauthorizedExhausted` does not run. The 401 stays when the session is over: the hook returns `'handled'`, or one of the two rejects and `tokenProvider` then answers `null`. If your hook throws to say that the session is over, let it return `'handled'`.

### Added

- `onOtherProfileErased` runs when a `profile_erased` answer is not provably about the current profile, for example because another account signed in while the request was open. Before, no hook ran, so the app never heard of it and the local data of the erased profile stayed on the device. The hook gets `subject` and `refusedAccount`, needs `sessionSubject`, and must keep the session.
- `isIdempotencyKeyExpired` and `IDEMPOTENCY_KEY_EXPIRED_CODE` from `@baukit/api-runtime/idempotency`.
- With `sessionSubject`, `createApiRuntime` and `createApiFetch` return an `AccountBoundFetch`, which has `accountBound: true`. Code that must never send a request with the token of another account can demand it by type. New types `AccountBoundApiRuntime` and `AccountBoundApiRuntimeOptions`.
- `OidcError`, `safeAuthErrorMessage` and `OidcErrorCode` from `@baukit/api-runtime/oidc-error` are the one error of the sign-in packages. `@baukit/auth-web` and `@baukit/auth-native` export them under the same names. `instanceof OidcError` compares the shape, so it also accepts the error of another installed copy.
- `isClerkSignedOutError` and `isClerkSessionRefusal` from `@baukit/api-runtime/clerk-refusal` tell whether Clerk itself ended a session. A 401 from a proxy does not count.
- `authorizationFailureReason(error, description)` and the type `AuthorizationFailureReason` from `@baukit/api-runtime/authorization-failure` say why an OIDC provider refused a sign-in: `already_signed_in`, `access_denied` or `other`. `@baukit/auth-web` and `@baukit/auth-native` set it as the `reason` of their `OidcError`.
- `withoutTokenCredential(token)` returns a copy of a JWT that names the same account and that no server accepts, to remember who was signed in.
- `throwIfAborted(signal)` throws a `NetworkError` with `aborted: true` once the signal aborted. Use it instead of `signal.throwIfAborted()`, which React Native lacks.

### Fixed

- After a commit, the next write with the same content gets a new idempotency key also while an asynchronous storage still deletes the old one. Before, it could carry the old key, and the server answered with the old result instead of writing.
- Two tabs or two key stores on one storage send the same intent with one key. Before, each could create its own, and the effect could happen twice. Browsers with Web Locks are covered across tabs, other runtimes inside one JavaScript context.
- A lost response is retried with its key also when storage dropped the write of the key, as a full `sessionStorage` does.
- `poll`, `erase` and the wait between two status reads of the profile erasure client work with a signal on a phone. Before, `poll(id, { signal })` threw a `TypeError` before it sent a request, because React Native has no `signal.throwIfAborted`. An abort now rejects with a `NetworkError` with `aborted: true` on a phone and on the web. Code that checked for the name `AbortError` checks `aborted` instead.
- An erasure that is aborted before its request is sent, also while the token loads, rejects with that `NetworkError`. Before, it could reject with `AmbiguousProfileErasureError` although the server never saw it.
- An idempotency key store without `keyFactory` on a runtime without `crypto.randomUUID`, such as React Native, throws an error that names `keyFactory`. Before, it threw a `TypeError`.

### Minor Changes

- Release the coordinated baukit 0.52.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.52.0
  - @baukit/type-guards@0.52.0

## 0.51.4

### Fixed

- `trackNetworkConnectivity` counts only `isConnected: false` as offline. Before, `isInternetReachable: false` did too, but on Android that value is false whenever the system cannot reach its own probe hosts, also while your server answers. An unknown state is not offline either. `onReconnect` still runs when `isInternetReachable` goes from false to true on an open connection, now at most once per 30 seconds. A return within that time is reported at its end. A missing value after `false` no longer counts as a return.
- With `sessionSubject`, a request is no longer sent, retried or replayed once another account is signed in. It fails with the code `account_changed`. Test for it with `isAccountChangedError`, show a translated text and load the data again. An unset subject means unknown, not another account. Without `sessionSubject` nothing changes and nothing is protected.
- `onProfileErased` also runs when the token was renewed or its refresh was rejected before the answer arrived. It does not run once another account is signed in. The first profile request can miss the erasure when its token is renewed meanwhile. The next request reports it.

### Changed

- With `sessionSubject`, the runtime calls `tokenProvider` again after a 401, a second time when it answers none, and compares the unverified `sub` with that of the refused token. When they differ, the request fails with `account_changed` and no hook runs. When the token was renewed while the request ran, the request is replayed with it and `onUnauthorized` is not called. When a token is opaque, the subject must be set and unchanged for a replay. With session cookies and no `tokenProvider`, a 401 is replayed only while the subject is set and unchanged.

### Added

- `context.refusedAccount` for `onProfileErased`, and `unverifiedTokenAccount(token)`.
- The types `TokenAccount`, `ErasedProfile` and `ClearSessionOptions`. The auth packages and `@baukit/data-contracts` export the same types.

### Patch Changes

- Release the coordinated baukit 0.51.4 train.
- Updated dependencies
  - @baukit/async@0.51.4
  - @baukit/type-guards@0.51.4

## 0.51.3

### Patch Changes

- Release the coordinated baukit 0.51.3 train.
- Updated dependencies
  - @baukit/async@0.51.3
  - @baukit/type-guards@0.51.3

## 0.51.2

### Patch Changes

- Release the coordinated baukit 0.51.2 train.
- Updated dependencies
  - @baukit/async@0.51.2
  - @baukit/type-guards@0.51.2

## 0.51.1

### Patch Changes

- Release the coordinated baukit 0.51.1 train.
- Updated dependencies
  - @baukit/async@0.51.1
  - @baukit/type-guards@0.51.1

## 0.51.0

### Minor Changes

- Release the coordinated baukit 0.51.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.51.0
  - @baukit/type-guards@0.51.0

## 0.50.0

### Minor Changes

- Release the coordinated baukit 0.50.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.50.0
  - @baukit/type-guards@0.50.0

## 0.49.3

### Patch Changes

- Release the coordinated baukit 0.49.3 train.
- Updated dependencies
  - @baukit/async@0.49.3
  - @baukit/type-guards@0.49.3

## 0.49.2

### Patch Changes

- Release the coordinated baukit 0.49.2 train.
- Updated dependencies
  - @baukit/async@0.49.2
  - @baukit/type-guards@0.49.2

## 0.49.1

### Patch Changes

- Release the coordinated baukit 0.49.1 train.
- Updated dependencies
  - @baukit/async@0.49.1
  - @baukit/type-guards@0.49.1

## 0.49.0

### Minor Changes

- Release the coordinated baukit 0.49.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.49.0
  - @baukit/type-guards@0.49.0

## 0.48.0

- Breaking: a `429` or `503` with a `Retry-After` longer than `maxRetryAfterMs` (30 s by default) is not retried. The call fails at once, and the cooldown holds the route for the whole time the server named. Before, the client cut the time to `maxRetryAfterMs` and asked again too early.
- Breaking: `maxCooldownMs` caps only the cooldown after network failures. The new `maxRetryAfterHoldMs` in `CooldownOptions`, one hour by default, caps the hold of a `Retry-After`.

### Minor Changes

- Release the coordinated baukit 0.48.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.48.0
  - @baukit/type-guards@0.48.0

## 0.47.1

### Patch Changes

- Release the coordinated baukit 0.47.1 train.
- Updated dependencies
  - @baukit/async@0.47.1
  - @baukit/type-guards@0.47.1

## 0.47.0

- Breaking: a `503` with `Retry-After` blocks only the method and path that answered, as a `429` does. It blocks the origin only with the header `x-baukit-unavailable-scope`, which `baukit-http` 0.47 sends when every route is down. Before, one optional read that answered `503` made every other call fail with `ApiUnavailableError`, and its retries extended that. `ApiUnavailableError.scope` is `origin` or `route`. An app that shows an outage banner opens it only for `origin`: copy `src/api-availability.ts` from the template.
- `@baukit/api-runtime/build-variant` has `isolateVariantEnvironment` and `variantCacheVersion`. A build with `APP_VARIANT` that calls the first one ignores `.env` files and inherited `EXPO_PUBLIC_*` variables that are no input of the variant. The second one names the Metro cache of the build, because Metro reuses files with the public values of an earlier build in them. Call both in your `app.config.ts` and `metro.config.js` as the template does. A bump alone changes nothing.

### Minor Changes

- Release the coordinated baukit 0.47.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.47.0
  - @baukit/type-guards@0.47.0

## 0.46.0

- Breaking for code that builds an `AccountConsentSnapshot` itself: it has `loading`, which is true until the first read of a signed-in account's choice ends. Before, a page could not tell an unread choice from one nobody made.
- Breaking: `buildVariantFrom` needs `labRealm`, the realm the product's lab API trusts. Before, a lab build of a product that shares a realm signed in against a realm named after the product, and the API refused every token. A build without `labRealm` and without `EXPO_PUBLIC_LAB_OIDC_ISSUER` fails and names both.

### Minor Changes

- Release the coordinated baukit 0.46.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.46.0
  - @baukit/type-guards@0.46.0

## 0.45.0

### Minor Changes

- Release the coordinated baukit 0.45.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.45.0
  - @baukit/type-guards@0.45.0

## 0.44.0

### Minor Changes

- Release the coordinated baukit 0.44.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.44.0
  - @baukit/type-guards@0.44.0

## 0.43.2

### Patch Changes

- Release the coordinated baukit 0.43.2 train.
- Updated dependencies
  - @baukit/async@0.43.2
  - @baukit/type-guards@0.43.2

## 0.43.1

### Patch Changes

- Release the coordinated baukit 0.43.1 train.
- Updated dependencies
  - @baukit/async@0.43.1
  - @baukit/type-guards@0.43.1

## 0.43.0

### Minor Changes

- Release the coordinated baukit 0.43.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.43.0
  - @baukit/type-guards@0.43.0

## 0.42.0

### Minor Changes

- Release the coordinated baukit 0.42.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.42.0
  - @baukit/type-guards@0.42.0

## 0.41.1

### Patch Changes

- Release the coordinated baukit 0.41.1 train.
- Updated dependencies
  - @baukit/async@0.41.1
  - @baukit/type-guards@0.41.1

## 0.41.0

- **Breaking:** for apps that copied `mobile/src/network-connectivity.ts` from the template, `trackNetworkConnectivity` takes the network first and has no default. `trackNetworkConnectivity(onReconnect, network = Network)` becomes `trackNetworkConnectivity(Network, onReconnect)`, with `import * as Network from 'expo-network'`. `isUsableNetwork` is no longer exported.
- **Breaking:** for apps that copied `mobile/src/build-variant.ts` from the template, `buildVariantFrom` takes the product as an object and no longer reads `MOBILE_OIDC_CLIENT_ID` itself. `buildVariantFrom(environment, productName)` becomes `buildVariantFrom(environment, { productName, oidcClientId: MOBILE_OIDC_CLIENT_ID })`. `withBuildVariant` is generic over the config and returns the type it gets.
- Errors that replace a caught error keep it in `cause`.
- `@baukit/api-runtime/build-variant` renames an Expo app for the dev and lab variants.
- `trackNetworkConnectivity(Network, onReconnect)` follows `expo-network`, for the `isOffline` option of `OriginCooldown`.
- New dependency `@baukit/async`. Failures that were dropped silently now go through `ignoreFailure`, so `reportIgnoredFailures` can show them.
- `@baukit/api-runtime/consent` stores the signed-in account's analytics choice at `/me/consents` and applies choices from other devices. A refusal that no account has taken yet survives reload and sign-out.

### Minor Changes

- Release the coordinated baukit 0.41.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.41.0
  - @baukit/type-guards@0.41.0

## 0.40.0

### Minor Changes

- Release the coordinated baukit 0.40.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.40.0

## 0.39.0

### Minor Changes

- Release the coordinated baukit 0.39.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.39.0

## 0.38.0

### Minor Changes

- Release the coordinated baukit 0.38.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.38.0

## 0.37.0

- `traceparentProvider` receives a second argument, `{ requestId }`, with the `x-request-id` the runtime
  sends. `@baukit/telemetry-web` uses it to report a failed call under the trace id it carried.

### Minor Changes

- Release the coordinated baukit 0.37.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.37.0

## 0.36.1

### Patch Changes

- Release the coordinated baukit 0.36.1 train.
- Updated dependencies
  - @baukit/type-guards@0.36.1

## 0.36.0

### Minor Changes

- Release the coordinated baukit 0.36.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.36.0

## 0.35.1

### Patch Changes

- Release the coordinated baukit 0.35.1 train.
- Updated dependencies
  - @baukit/type-guards@0.35.1

## 0.35.0

### Minor Changes

- Release the coordinated baukit 0.35.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.35.0

## 0.34.1

- With `requestTimeoutMs` set, the runtime returns the transport's own `Response` again instead of re-wrapping its body. The wrapper made Chromium cancel some requests after the whole body had arrived (`net::ERR_ABORTED` instead of a finished load), so Playwright's `response.finished()` never resolved. The attempt signal is now `AbortSignal.any([caller, timeout])`, so aborting the caller's signal after the headers still closes an SSE or streaming body. The timeout still stops at the headers. Without `AbortSignal.any` (React Native, older runtimes) the caller's abort reaches the transport only until the headers arrive, as in 0.32.0.

### Patch Changes

- Release the coordinated baukit 0.34.1 train.
- Updated dependencies
  - @baukit/type-guards@0.34.1

## 0.34.0

- With `requestTimeoutMs` set, a `204`, `205` or `304` response is returned as is instead of re-wrapped. Browsers give these an empty body stream, and the `Response` constructor throws for a null-body status with a body, so 0.33.0 failed every such call (a `DELETE` answering `204`) with a network error.
- With `requestTimeoutMs` set, a response is returned as is when the global `Response` cannot hold a stream body. React Native's `Response` polyfill stores a stream body as the text `[object ReadableStream]`, and Expo SDK 57's `expo/fetch` gives every response a stream body, so 0.33.0 broke every JSON response in those apps. Aborting the caller's signal after the headers then no longer closes the body there, as before 0.33.0.

### Minor Changes

- Release the coordinated baukit 0.34.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.34.0

## 0.33.0

- `CooldownOptions` takes an optional `isOffline`, which defaults to the `navigator.onLine === false` check. On React Native `navigator.onLine` is undefined, so pass a check backed by the device network state and call `reconnected()` when it comes back. Without it, airplane-mode failures count toward the threshold and the hold refuses the first call after reconnecting.
- With `requestTimeoutMs` set, aborting the caller's signal after the response headers now aborts the transport signal until the body is read, cancelled or errored, so an aborted SSE or streaming body closes. The per-attempt timeout still stops at the headers. Responses with a stream body are re-wrapped with the same status, headers, `url`, `redirected` and `type`. Without a stream body (React Native fetch) the abort link still ends at the headers.
- `OriginCooldown` ignores network failures while `navigator.onLine` is `false` and drops network failure cooldowns through `reconnected()` the first time it sees the browser online again, so the first call after reconnecting is sent. It adds no event listener; call `reconnected()` from your own `online` handler to react earlier. `Retry-After` holds stay. Expired route holds are dropped when read.
- A `429` with `Retry-After` holds only its method and path (query ignored) instead of the whole origin. `503` still holds the origin. `blockedUntil` and `coolDown` take an optional route.
- `OriginCooldown` is exported, and `cooldown` accepts an instance. Runtimes given the same instance share one cooldown; the default stays per runtime.

### Minor Changes

- Release the coordinated baukit 0.33.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.33.0

## 0.32.0

- Breaking: each attempt times out after `requestTimeoutMs` (default 30,000 ms, `false` disables it). A timeout rejects with a retryable `NetworkError`.
- Breaking: a per-origin cooldown is on by default (`cooldown`, `false` disables it). A `429` or `503` with `Retry-After`, or 5 network failures in a row, block the origin; calls then reject with the new `ApiUnavailableError` (`retryAt`, `isApiUnavailableError`) without sending a request. The network cooldown starts at 30 s minus up to 20% jitter and doubles per run up to 300 s.
- `GET` and `HEAD` retry `429` and `503` after their `Retry-After`, clamped to `maxRetryAfterMs` (default 30,000 ms). `now` sets the clock for cooldowns and `Retry-After` dates.
- `fullJitterBackoffMs` returns whole milliseconds and saturates like `fixtures/resilience/backoff-v1.json`.

### Minor Changes

- Release the coordinated baukit 0.32.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.32.0

## 0.31.0

- Breaking: a path starting with `/` stays under the base path, so `/items` on base `https://api.example.test/v1` goes to `/v1/items`.
- `Authorization`, `onUnauthorized`, the 401 replay and `onProfileErased` apply only to requests for the base origin under the base path.
- New `sessionSubject` option. The runtime drops a 401 or erasure signal when the subject changed while the request was in flight.

See `docs/migrations/client-identity-signals.md`.

### Minor Changes

- Release the coordinated baukit 0.31.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.31.0

## 0.30.6

### Patch Changes

- Release the coordinated baukit 0.30.6 train.
- Updated dependencies
  - @baukit/type-guards@0.30.6

## 0.30.5

### Patch Changes

- Release the coordinated baukit 0.30.5 train.
- Updated dependencies
  - @baukit/type-guards@0.30.5

## 0.30.4

### Patch Changes

- Release the coordinated baukit 0.30.4 train.
- Updated dependencies
  - @baukit/type-guards@0.30.4

## 0.30.3

### Patch Changes

- Release the coordinated baukit 0.30.3 train.
- Updated dependencies
  - @baukit/type-guards@0.30.3

## 0.30.2

### Patch Changes

- Release the coordinated baukit 0.30.2 train.
- Updated dependencies
  - @baukit/type-guards@0.30.2

## 0.30.1

### Patch Changes

- Release the coordinated baukit 0.30.1 train.
- Updated dependencies
  - @baukit/type-guards@0.30.1

## 0.30.0

### Minor Changes

- Release the coordinated baukit 0.30.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.30.0

## 0.29.0

### Minor Changes

- Release the coordinated baukit 0.29.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.29.0

## 0.28.8

### Patch Changes

- Release the coordinated baukit 0.28.8 train.
- Updated dependencies
  - @baukit/type-guards@0.28.8

## 0.28.7

### Patch Changes

- Release the coordinated baukit 0.28.7 train.
- Updated dependencies
  - @baukit/type-guards@0.28.7

## 0.28.6

### Patch Changes

- Release the coordinated baukit 0.28.6 train.
- Updated dependencies
  - @baukit/type-guards@0.28.6

## 0.28.5

### Patch Changes

- Release the coordinated baukit 0.28.5 train.
- Updated dependencies
  - @baukit/type-guards@0.28.5

## 0.28.4

### Patch Changes

- Release the coordinated baukit 0.28.4 train.
- Updated dependencies
  - @baukit/type-guards@0.28.4

## 0.28.3

### Patch Changes

- Release the coordinated baukit 0.28.3 train.
- Updated dependencies
  - @baukit/type-guards@0.28.3

## 0.28.2

### Patch Changes

- Release the coordinated baukit 0.28.2 train.
- Updated dependencies
  - @baukit/type-guards@0.28.2

## 0.28.1

### Patch Changes

- Release the coordinated baukit 0.28.1 train.
- Updated dependencies
  - @baukit/type-guards@0.28.1

## 0.28.0

### Minor Changes

- Release the coordinated baukit 0.28.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.28.0

## 0.27.4

### Patch Changes

- Release the coordinated baukit 0.27.4 train.
- Updated dependencies
  - @baukit/type-guards@0.27.4

## 0.27.3

### Patch Changes

- Release the coordinated baukit 0.27.3 train.
- Updated dependencies
  - @baukit/type-guards@0.27.3

## 0.27.2

### Patch Changes

- Release the coordinated baukit 0.27.2 train.
- Updated dependencies
  - @baukit/type-guards@0.27.2

## 0.27.1

### Patch Changes

- Release the coordinated baukit 0.27.1 train.
- Updated dependencies
  - @baukit/type-guards@0.27.1

## 0.27.0

### Minor Changes

- Release the coordinated baukit 0.27.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.27.0

## 0.26.7

### Patch Changes

- Release the coordinated baukit 0.26.7 train.
- Updated dependencies
  - @baukit/type-guards@0.26.7

## 0.26.6

### Patch Changes

- Release the coordinated baukit 0.26.6 train.
- Updated dependencies
  - @baukit/type-guards@0.26.6

## 0.26.5

### Patch Changes

- Release the coordinated baukit 0.26.5 train.
- Updated dependencies
  - @baukit/type-guards@0.26.5

## 0.26.4

### Patch Changes

- Release the coordinated baukit 0.26.4 train.
- Updated dependencies
  - @baukit/type-guards@0.26.4

## 0.26.3

### Patch Changes

- Release the coordinated baukit 0.26.3 train.
- Updated dependencies
  - @baukit/type-guards@0.26.3

## 0.26.2

### Patch Changes

- Release the coordinated baukit 0.26.2 train.
- Updated dependencies
  - @baukit/type-guards@0.26.2

## 0.26.1

### Patch Changes

- Release the coordinated baukit 0.26.1 train.
- Updated dependencies
  - @baukit/type-guards@0.26.1

## 0.26.0

### Minor Changes

- Release the coordinated baukit 0.26.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.26.0

## 0.25.2

### Patch Changes

- Release the coordinated baukit 0.25.2 train.
- Updated dependencies
  - @baukit/type-guards@0.25.2

## 0.25.1

### Patch Changes

- Release the coordinated baukit 0.25.1 train.
- Updated dependencies
  - @baukit/type-guards@0.25.1

## 0.25.0

### Minor Changes

- Release the coordinated baukit 0.25.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.25.0

## 0.24.0

### Minor Changes

- Release the coordinated baukit 0.24.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.24.0

## 0.23.0

### Minor Changes

- Release the coordinated baukit 0.23.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.23.0

## 0.22.0

### Minor Changes

- Release the coordinated baukit 0.22.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.22.0

## 0.21.0

### Minor Changes

- Release the coordinated baukit 0.21.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.21.0

## 0.20.0

### Minor Changes

- Release the coordinated baukit 0.20.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.20.0

## 0.19.2

### Patch Changes

- Release the coordinated baukit 0.19.2 train.
- Updated dependencies
  - @baukit/type-guards@0.19.2

## 0.19.1

### Patch Changes

- Release the coordinated baukit 0.19.1 train.
- Updated dependencies
  - @baukit/type-guards@0.19.1

## 0.19.0

### Minor Changes

- Release the coordinated baukit 0.19.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.19.0

## 0.18.3

### Patch Changes

- Release the coordinated baukit 0.18.3 train.

## 0.18.2

### Patch Changes

- Release the coordinated baukit 0.18.2 train.

## 0.18.1

### Patch Changes

- Release the coordinated baukit 0.18.1 train.

## 0.18.0

### Minor Changes

- Release the coordinated baukit 0.18.0 train.

## 0.17.1

### Patch Changes

- Release the coordinated baukit 0.17.1 train.

## 0.17.0

### Minor Changes

- Release the coordinated baukit 0.17.0 train.

## 0.16.0

### Minor Changes

- Release the coordinated baukit 0.16.0 train.

## 0.15.0

### Minor Changes

- 8938b1d: `createProfileErasureClient` accepts `routes: { eraseMethod, erasePath, statusPath }`, so a product that erases through another route, such as `POST /v1/me/erasure` with `GET /v1/me/erasure/{operationId}`, uses the client directly. `templateProfileErasureRoutes` holds the default `DELETE /me` and `GET /me/erasures/{operationId}`. A status path without `{operationId}` throws a `TypeError` when the client is created.
- Release the coordinated baukit 0.15.0 train.

## 0.14.1

### Patch Changes

- Release the coordinated baukit 0.14.1 train.

## 0.14.0

### Minor Changes

- Release the coordinated baukit 0.14.0 train.

## 0.13.0

### Minor Changes

- Release the coordinated baukit 0.13.0 train.

## 0.12.2

### Patch Changes

- Release the coordinated baukit 0.12.2 train.

## 0.12.1

### Patch Changes

- Release the coordinated baukit 0.12.1 train.

## 0.12.0

### Minor Changes

- Release the coordinated baukit 0.12.0 train.

## 0.11.3

### Patch Changes

- Release the coordinated baukit 0.11.3 train.

## 0.11.2

### Patch Changes

- Release the coordinated baukit 0.11.2 train.

## 0.11.1

### Patch Changes

- Release the coordinated baukit 0.11.1 train.

## 0.11.0

### Minor Changes

- Release the coordinated baukit 0.11.0 train.

## 0.10.32

### Patch Changes

- Release the coordinated baukit 0.10.32 train.

## 0.10.31

### Patch Changes

- Release the coordinated baukit 0.10.31 train.

## 0.10.30

### Patch Changes

- Release the coordinated baukit 0.10.30 train.

## 0.10.29

### Patch Changes

- Release the coordinated baukit 0.10.29 train.

## 0.10.28

### Patch Changes

- Release the coordinated baukit 0.10.28 train.

## 0.10.27

### Patch Changes

- Release the coordinated baukit 0.10.27 train.

## 0.10.26

### Patch Changes

- Release the coordinated baukit 0.10.26 train.

## 0.10.25

### Patch Changes

- Release the coordinated baukit 0.10.25 train.

## 0.10.24

### Patch Changes

- Release the coordinated baukit 0.10.24 train.

## 0.10.23

### Patch Changes

- Release the coordinated baukit 0.10.23 train.

## 0.10.22

### Patch Changes

- Release the coordinated baukit 0.10.22 train.

## 0.10.21

### Patch Changes

- Release the coordinated baukit 0.10.21 train.

## 0.10.20

### Patch Changes

- Release the coordinated baukit 0.10.20 train.

## 0.10.19

### Patch Changes

- Release the coordinated baukit 0.10.19 train.

## 0.10.18

### Patch Changes

- Release the coordinated baukit 0.10.18 train.

## 0.10.17

### Patch Changes

- Release the coordinated baukit 0.10.17 train.

## 0.10.16

### Patch Changes

- Release the coordinated baukit 0.10.16 train.

## 0.10.15

### Patch Changes

- Release the coordinated baukit 0.10.15 train.

## 0.10.14

### Patch Changes

- Release the coordinated baukit 0.10.14 train.

## 0.10.13

- A 401 response with error code `profile_erased` now calls the new `onProfileErased` handler instead of `onUnauthorized` and `onUnauthorizedExhausted`, so no credential refresh runs. The runtime awaits the handler and ignores its return value; there is no `'handled'` result. The request still rejects with the normal `ApiError` whose code is `profile_erased`, so existing branches on that rejection keep working. An error thrown by the handler does not replace that `ApiError`.

### Patch Changes

- Release the coordinated baukit 0.10.13 train.

## 0.10.12

### Patch Changes

- Release the coordinated baukit 0.10.12 train.

## 0.10.11

### Patch Changes

- Release the coordinated baukit 0.10.11 train.

## 0.10.10

### Patch Changes

- Release the coordinated baukit 0.10.10 train.

## 0.10.9

### Patch Changes

- Release the coordinated baukit 0.10.9 train.

## 0.10.8

### Patch Changes

- Release the coordinated baukit 0.10.8 train.

## 0.10.7

### Patch Changes

- Release the coordinated baukit 0.10.7 train.

## 0.10.6

### Patch Changes

- Release the coordinated baukit 0.10.6 train.

## 0.10.5

### Patch Changes

- Release the coordinated baukit 0.10.5 train.

## 0.10.4

### Patch Changes

- Release the coordinated baukit 0.10.4 train.

## 0.10.3

### Patch Changes

- Release the coordinated baukit 0.10.3 train.

## 0.10.2

### Patch Changes

- Release the coordinated baukit 0.10.2 train.

## 0.10.1

### Patch Changes

- Release the coordinated baukit 0.10.1 train.

## 0.10.0

- Move shipped notes out of Unreleased into their release sections.

### Minor Changes

- Release the coordinated baukit 0.10.0 train.

## 0.9.0

### Minor Changes

- Release the coordinated baukit 0.9.0 train.

## 0.8.0

### Minor Changes

- Release the coordinated baukit 0.8.0 train.

## 0.7.4

### Patch Changes

- Release the coordinated baukit 0.7.4 train.

## 0.7.3

- Publish the TypeScript sources referenced by JavaScript and declaration maps. Check source paths in the packed archive.

### Patch Changes

- Release the coordinated baukit 0.7.3 train.

## 0.7.2

### Patch Changes

- Release the coordinated baukit 0.7.2 train.

## 0.7.1

- Report failed erasure replays with a typed operation failure and retain the key for reconciliation after repair. Test the shared Rust wire receipts.

### Patch Changes

- Release the coordinated baukit 0.7.1 train.

## 0.7.0

- Remove durable erasure keys after definitive receipts. Preserve committed receipts when local key removal fails.
- Add the `/erasure` client with durable idempotency keys, typed receipts, fenced-subject handling, and bounded, abortable status polling.

### Minor Changes

- Release the coordinated baukit 0.7.0 train.

## 0.6.0

### Minor Changes

- Release the coordinated baukit 0.6.0 train.

## 0.5.2

### Patch Changes

- Release the coordinated baukit 0.5.2 train.

## 0.5.1

### Patch Changes

- fa3e0c3: `MutationIntent` takes any body that JSON carries unchanged. It is now generic, `MutationIntent<Body extends JsonCompatible<Body> = JsonValue>`, so interface-typed request bodies no longer need a cast to `JsonValue`. `keyFor`, `settle`, `sendIdempotentMutation`, and `canonicalJson` infer the body type. Members set to `undefined` are left out of the key, and `undefined` array items encode as `null`, as `JSON.stringify` does. New type: `JsonCompatible`.

  `createIdempotencyKeyStore` accepts `classifyError`, a `MutationErrorClassifier` that maps the product's own API errors to an outcome and returns `undefined` for the rest. The store exposes `classifyError(error)`, which applies it before `classifyMutationError`, and `sendIdempotentMutation` settles failed sends with it. `classifyMutationStatus` takes an optional error code and treats `idempotency_key_in_progress` as possibly committed.

  Overlapping calls for the same intent share one key from the first `keyFor` until the intent settles, even while storage is still reading or when storage drops writes. A failed lookup does not block the next one.

  New subpath `@baukit/api-runtime/backoff` exports `fullJitterBackoffMs` and `BackoffPolicy`, the delay formula `createApiFetch` already used. It imports nothing.

  Breaking: `IdempotencyKeyStore` gains a required `classifyError` method, and its `keyFor` and `settle` are generic. A hand-written store or test double must add the method.

- Release the coordinated baukit 0.5.1 train.

## 0.5.0

### Minor Changes

- 4793121: Move wire names to camelCase to match the Baukit HTTP APIs.

  Breaking changes:

  - `@baukit/api-runtime`: `parseApiErrorEnvelope` reads only `error.requestId`. An envelope that carries `request_id` and no `requestId` is no longer an `ApiError`. `ApiErrorEnvelope.error.request_id` is now `requestId`.
  - `@baukit/events`: `EventEnvelopeSchema` and `EventEnvelope` use `eventId`, `userId`, `occurredAt`, `sourceApp`, and `schemaVersion` instead of `event_id`, `user_id`, `occurred_at`, `source_app`, and `schema_version`, and still describe schema version 1. `IngestOutcomeSchema` uses `ledgerEntryId` instead of `ledger_entry_id`. `EventPayloadSchema` accepts camelCase keys (`/^[a-z][a-zA-Z0-9]{0,63}$/`) and rejects snake_case keys.
  - `@baukit/sync-client`: `toSnakeCaseSnapshot`, `toSnakeCaseFailure`, `SnakeCaseSyncStatusSnapshot`, and `SnakeCaseSyncFailure` are removed. Read the camelCase `SyncStatusSnapshot` directly. The documented `resync_required` detail is `details.horizonRevision` and the pull page flag is `hasMore`.

- bb0121b: Add keyed mutation support.

  `/idempotency` is a new entry point, not re-exported from the package root. `createIdempotencyKeyStore` keeps one `Idempotency-Key` per account, operation, and body, compared by canonical JSON, until the outcome is definite or `ttlMs` passes. Keys default to `crypto.randomUUID()` and in-memory storage; `storage` takes an `IdempotencyKeyStorage` port to keep them across reloads. `classifyMutationStatus` and `classifyMutationError` return `committed`, `not-committed`, or `possibly-committed`. Network errors, aborts, 408, 429, 5xx, 409 `idempotency_key_in_progress`, and unknown throws are possibly committed and keep the key. `sendIdempotentMutation` gets the key, sends, and settles it. `canonicalJson` and `IDEMPOTENCY_KEY_IN_PROGRESS_CODE` are exported too.

  The package root exports `IDEMPOTENCY_KEY_HEADER`. `RetryableMethod` now includes `POST` and `PATCH`, and `createApiFetch` retries them only when `retry.methods` names them and the request carries `Idempotency-Key`. Unkeyed `POST` and `PATCH` still never retry.

  Break: before, `retry.methods` silently dropped `POST` and `PATCH`. A caller that already listed them now gets retries for keyed requests. Remove them from `methods` to keep the old behavior.

- 8d268e1: Add a `default` export condition next to `import` on every export except the ESM-only `./vitest` subpaths. Jest and other CommonJS-condition resolvers now find `@baukit/*` without a `moduleNameMapper`. Each package's `test` script packs the package and resolves every export under `require` conditions from the archive.
- Release the coordinated baukit 0.5.0 train.

## 0.4.0

### Minor Changes

- Release the coordinated baukit 0.4.0 train.

## 0.3.0

### Minor Changes

- Release the coordinated baukit 0.3.0 train.
- a299f89: Add dependency-free, display-only identity hints from unverified JWT claims with product-supplied fallback text.

## 0.2.1

### Patch Changes

- Release the coordinated baukit 0.2.1 train.
- b659dde: Fix generated Expo apps so Metro bundles the shared product-root limits policy without crawling
  sibling build and dependency directories.

## 0.2.0

### Minor Changes

- Release the coordinated baukit 0.2.0 train.

## 0.1.2

### Patch Changes

- Release the coordinated baukit 0.1.2 train.

## 0.1.1

### Patch Changes

- Release the coordinated baukit 0.1.1 train.

## 0.1.0

### Minor Changes

- First public release of `@baukit/api-runtime`.
