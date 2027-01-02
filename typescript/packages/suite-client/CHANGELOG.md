# Changelog

## [Unreleased]

## 0.56.0

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.56.0
  - @baukit/integrations-client@0.56.0
  - @baukit/localization-core@0.56.0
  - @baukit/type-guards@0.56.0

## 0.55.0

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.55.0
  - @baukit/integrations-client@0.55.0
  - @baukit/localization-core@0.55.0
  - @baukit/type-guards@0.55.0

## 0.54.0

### Breaking

- `SuiteErrorCode` includes `unavailable`.

### Added

- `SuiteConnectedAppsStore.load`, `ConnectedApps.load`, `SuiteClient.peers`, `SuiteClient.list`, `SuiteClient.preview`, `authorize`, `complete`, `SuiteAuthorizeMachine.load`, `SuiteLinkedMachine.restore` and `SuiteSession.handleRedirect` accept `{ passNetworkHold: true }`.
- `SuiteTransport.request` receives an optional fourth `options` argument (`SuiteRequestOptions`) when provided.
- `SuiteClient.forPress()` creates a client whose requests pass the network hold. `retry` on `useSuiteAuthorize` and `useSuiteLinked`, plus `approve`, `deny`, `connect` and `run`, pass the network hold.

### Fixed

- German suite messages use `EP` instead of `XP`.

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.54.0
  - @baukit/integrations-client@0.54.0
  - @baukit/localization-core@0.54.0
  - @baukit/type-guards@0.54.0

## 0.53.0

### Added

- `retryAfterMs` on the errors of `SuiteConnectedAppsStore` and on every `failed` state: how long the server
  asked to wait, as in the `retryAfterMs` of `ApiError` and `HttpError` of `@baukit/api-runtime`. It is
  absent when the answer named no wait, and with a transport of your own whose errors have no `retryAfterMs`.

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.53.0
  - @baukit/integrations-client@0.53.0
  - @baukit/localization-core@0.53.0
  - @baukit/type-guards@0.53.0

## 0.52.0

### Breaking

- An approval that the user did not click carries `automatic: true`. A server of an earlier release refuses it,
  so update the server before the web app.
- `SuiteLinkedMachine` takes `platform`. On `web` its `login` state returns to `/suite/linked` without the
  query, so the one-time code of a connection no longer reaches `sessionStorage` during a sign-in.
- `SuiteClient` requires a second argument, `isCurrentIdentity`, that says whether its account is still
  signed in. Every request of the client fails with `unauthenticated` once it answers `false`.
- `SuiteTransport` requires `accountBound: true`, and `suiteFetchTransport` takes only a `fetch` that has it.
  `createApiRuntime` and `createApiFetch` of `@baukit/api-runtime` return one when you pass `sessionSubject`.
- `AuthorizeState` has the new type `ended`. `SuiteAuthorizeMachine` belongs to the account of its client.
  When that account is gone, the machine is `ended`: it sends nothing more, reports no late error and no
  redirect, and does not return the redirect of an earlier approval again. Before, such a page could show
  `failed` with `unauthenticated`. Show neither an error nor anything of the old account.

### Added

- `runtime.notices` keeps the last notice of a link or connection. It is the `SuiteNoticeStore` that
  `createSuiteNoticeStore` builds, so an app needs none of its own. The README also shows a transport that
  loads with its first request.
- `deleteSuiteOAuthRecord(port, { product, subject })` deletes the started connection of an erased account.
  `@baukit/suite-client/oauth-storage` exports it without the rest of the client.
- `connect` of the session, the store and `ConnectedApps` takes a `signal` that drops a connect before
  the sign-in opens. `useConnectedApps` takes `focused` for a screen that stays mounted behind another one.
- `SuiteAuthorizeMachine.end()`, for a page that closes or changes its account.
- `SuiteClient.isCurrentIdentity()` and the type `SuiteIdentityCheck`.
- `@baukit/suite-client/conformance` checks the authorize and the linked page of a product while another
  account signs in.

### Fixed

- `useSuiteLinked` completes the callback of the next connection when the router keeps the page open for it.
  Before, the page only knew the first callback, and the new connection was not finished.
- `useSuiteAuthorize` shows the next request that arrives while the account switches. Before, the sign-in
  led back to the request before.
- A connect no longer opens the other app or the sign-in window after the user left the screen or the
  account changed while it was prepared. `useConnectedApps` drops it on unmount and `deactivate()` with the
  account. The record is deleted and no notice appears.
- A connect whose start fails leaves no record in the storage.
- `createSuiteOAuthStorage` deletes the record of a started connection that is ten minutes old and reads it
  as none. Before, it stayed on the device until the next connect of that account.
- `useSuiteAuthorize` sends no approval after its page closed or another account signed in, also when the
  preview was still loading. A sign-in in another tab counts too. The name of the account and the peer leave
  the screen with the account.

### Minor Changes

- Release the coordinated baukit 0.52.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.52.0
  - @baukit/integrations-client@0.52.0
  - @baukit/localization-core@0.52.0
  - @baukit/type-guards@0.52.0

## 0.51.4

### Patch Changes

- Release the coordinated baukit 0.51.4 train.
- Updated dependencies
  - @baukit/async@0.51.4
  - @baukit/integrations-client@0.51.4
  - @baukit/localization-core@0.51.4
  - @baukit/type-guards@0.51.4

## 0.51.3

### Patch Changes

- Release the coordinated baukit 0.51.3 train.
- Updated dependencies
  - @baukit/async@0.51.3
  - @baukit/integrations-client@0.51.3
  - @baukit/localization-core@0.51.3
  - @baukit/type-guards@0.51.3

## 0.51.2

### Patch Changes

- Release the coordinated baukit 0.51.2 train.
- Updated dependencies
  - @baukit/async@0.51.2
  - @baukit/integrations-client@0.51.2
  - @baukit/localization-core@0.51.2
  - @baukit/type-guards@0.51.2

## 0.51.1

### Patch Changes

- Release the coordinated baukit 0.51.1 train.
- Updated dependencies
  - @baukit/async@0.51.1
  - @baukit/integrations-client@0.51.1
  - @baukit/localization-core@0.51.1
  - @baukit/type-guards@0.51.1

## 0.51.0

### Minor Changes

- Release the coordinated baukit 0.51.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.51.0
  - @baukit/integrations-client@0.51.0
  - @baukit/localization-core@0.51.0
  - @baukit/type-guards@0.51.0

## 0.50.0

### Minor Changes

- Release the coordinated baukit 0.50.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.50.0
  - @baukit/integrations-client@0.50.0
  - @baukit/localization-core@0.50.0
  - @baukit/type-guards@0.50.0

## 0.49.3

### Patch Changes

- Release the coordinated baukit 0.49.3 train.
- Updated dependencies
  - @baukit/async@0.49.3
  - @baukit/integrations-client@0.49.3
  - @baukit/localization-core@0.49.3
  - @baukit/type-guards@0.49.3

## 0.49.2

### Patch Changes

- Release the coordinated baukit 0.49.2 train.
- Updated dependencies
  - @baukit/async@0.49.2
  - @baukit/integrations-client@0.49.2
  - @baukit/localization-core@0.49.2
  - @baukit/type-guards@0.49.2

## 0.49.1

### Patch Changes

- Release the coordinated baukit 0.49.1 train.
- Updated dependencies
  - @baukit/async@0.49.1
  - @baukit/integrations-client@0.49.1
  - @baukit/localization-core@0.49.1
  - @baukit/type-guards@0.49.1

## 0.49.0

### Minor Changes

- Release the coordinated baukit 0.49.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.49.0
  - @baukit/integrations-client@0.49.0
  - @baukit/localization-core@0.49.0
  - @baukit/type-guards@0.49.0

## 0.48.0

- Add `createSuiteRuntime`, which builds the client, session, navigation store and connected apps store for one account. Requests of a replaced account fail with `unauthenticated` and their results reach no store.
- Add `SuiteRuntimeProvider`, `useConnectedApps`, `useSuiteRefreshOnResume`, `useSuiteAuthorize` and `useSuiteLinked` in `@baukit/suite-client/react`. React is an optional peer dependency that only this subpath needs.
- Add `createSuiteOAuthStorage`, which keeps one in-flight record per account in a `KeyValueStore` or `SecureStoragePort` and deletes an unreadable record. A product that moves to it from its own storage key loses a connect that is in flight during the update, and the user starts that connect again.
- A request that the server answers with `profile_erased` keeps that code although the answer also ends the session. `useSuiteAuthorize` then waits for `switchAccount` or `retry` and starts no sign-in on its own.
- `useConnectedApps` clears the result of the last operation when the screen unmounts, so it does not show again on the next visit. A product with its own screen binding calls `store.showResult()`.
- `connect` and `run` resolve with `done`, `failed` or `skipped`, and `busyAction` names the running operation.
- Add the text `Continue` to `suiteMessages`, for the button of the `redirect` state.
- Add `SuiteConnectedAppsStore`. A load that began before an operation or before a newer load never replaces the list, and the list stays after a cancelled, denied or failed operation.
- Add `createSuiteLoginClaims`, which stops a sign-in loop when a sign-in returns without a session.
- Add `suiteFetchTransport`, `suiteIntentRoute`, `suiteLinkedUrl`, `defaultSuiteReplayDate`, `clampSuiteReplayDate` and `isSuiteReplayDate`.
- `SuiteFlowError`, the failed state of `ConnectedApps` and the suite error notice carry the `details` of a server error.

### Minor Changes

- Release the coordinated baukit 0.48.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.48.0
  - @baukit/integrations-client@0.48.0
  - @baukit/localization-core@0.48.0
  - @baukit/type-guards@0.48.0

## 0.47.1

### Patch Changes

- Release the coordinated baukit 0.47.1 train.
- Updated dependencies
  - @baukit/async@0.47.1
  - @baukit/integrations-client@0.47.1
  - @baukit/localization-core@0.47.1
  - @baukit/type-guards@0.47.1

## 0.47.0

### Minor Changes

- Release the coordinated baukit 0.47.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.47.0
  - @baukit/integrations-client@0.47.0
  - @baukit/localization-core@0.47.0
  - @baukit/type-guards@0.47.0

## 0.46.0

### Minor Changes

- Release the coordinated baukit 0.46.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.46.0
  - @baukit/integrations-client@0.46.0
  - @baukit/localization-core@0.46.0
  - @baukit/type-guards@0.46.0

## 0.45.0

### Minor Changes

- Release the coordinated baukit 0.45.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.45.0
  - @baukit/integrations-client@0.45.0
  - @baukit/localization-core@0.45.0
  - @baukit/type-guards@0.45.0

## 0.44.0

### Minor Changes

- Release the coordinated baukit 0.44.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.44.0
  - @baukit/integrations-client@0.44.0
  - @baukit/localization-core@0.44.0
  - @baukit/type-guards@0.44.0

## 0.43.2

### Patch Changes

- Release the coordinated baukit 0.43.2 train.
- Updated dependencies
  - @baukit/async@0.43.2
  - @baukit/integrations-client@0.43.2
  - @baukit/localization-core@0.43.2
  - @baukit/type-guards@0.43.2

## 0.43.1

### Patch Changes

- Release the coordinated baukit 0.43.1 train.
- Updated dependencies
  - @baukit/async@0.43.1
  - @baukit/integrations-client@0.43.1
  - @baukit/localization-core@0.43.1
  - @baukit/type-guards@0.43.1

## 0.43.0

### Minor Changes

- Release the coordinated baukit 0.43.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.43.0
  - @baukit/integrations-client@0.43.0
  - @baukit/localization-core@0.43.0
  - @baukit/type-guards@0.43.0

## 0.42.0

### Minor Changes

- Release the coordinated baukit 0.42.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.42.0
  - @baukit/integrations-client@0.42.0
  - @baukit/localization-core@0.42.0
  - @baukit/type-guards@0.42.0

## 0.41.1

### Patch Changes

- Release the coordinated baukit 0.41.1 train.
- Updated dependencies
  - @baukit/async@0.41.1
  - @baukit/integrations-client@0.41.1
  - @baukit/localization-core@0.41.1
  - @baukit/type-guards@0.41.1

## 0.41.0

- **Breaking:** `coordinator.clock` of `SuiteSession` (`OAuthClock` from `@baukit/integrations-client`) replaces `setTimeout` and `clearTimeout(handle: unknown)` with `schedule(callback, ms): () => void`. `clearTimeout: (handle) => { clearTimeout(handle as ReturnType<typeof setTimeout>); }` becomes `schedule: (task, ms) => { const handle = setTimeout(task, ms); return () => { clearTimeout(handle); }; }`, with no cast.
- New dependency `@baukit/async`. Failures that were dropped silently now go through `ignoreFailure`, so `reportIgnoredFailures` can show them.

### Minor Changes

- Release the coordinated baukit 0.41.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.41.0
  - @baukit/integrations-client@0.41.0
  - @baukit/localization-core@0.41.0
  - @baukit/type-guards@0.41.0

## 0.40.0

### Minor Changes

- Release the coordinated baukit 0.40.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.40.0
  - @baukit/localization-core@0.40.0
  - @baukit/type-guards@0.40.0

## 0.39.0

### Minor Changes

- Release the coordinated baukit 0.39.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.39.0
  - @baukit/localization-core@0.39.0
  - @baukit/type-guards@0.39.0

## 0.38.0

### Minor Changes

- Release the coordinated baukit 0.38.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.38.0
  - @baukit/localization-core@0.38.0
  - @baukit/type-guards@0.38.0

## 0.37.0

### Minor Changes

- Release the coordinated baukit 0.37.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.37.0
  - @baukit/localization-core@0.37.0
  - @baukit/type-guards@0.37.0

## 0.36.1

### Patch Changes

- Release the coordinated baukit 0.36.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.36.1
  - @baukit/localization-core@0.36.1
  - @baukit/type-guards@0.36.1

## 0.36.0

### Minor Changes

- Release the coordinated baukit 0.36.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.36.0
  - @baukit/localization-core@0.36.0
  - @baukit/type-guards@0.36.0

## 0.35.1

### Patch Changes

- Release the coordinated baukit 0.35.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.35.1
  - @baukit/localization-core@0.35.1
  - @baukit/type-guards@0.35.1

## 0.35.0

### Minor Changes

- Release the coordinated baukit 0.35.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.35.0
  - @baukit/localization-core@0.35.0
  - @baukit/type-guards@0.35.0

## 0.34.1

### Patch Changes

- Release the coordinated baukit 0.34.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.34.1
  - @baukit/localization-core@0.34.1
  - @baukit/type-guards@0.34.1

## 0.34.0

### Minor Changes

- Release the coordinated baukit 0.34.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.34.0
  - @baukit/localization-core@0.34.0
  - @baukit/type-guards@0.34.0

## 0.33.0

### Fixed

- `checkedAuthorizeUrl` throws `SuiteAuthorizeUrlError`, a `TypeError` with code `suite_authorize_url_rejected`, so `SuiteSession` failures from a rejected authorize URL no longer read as `suite_unavailable`. The code is exported in the new `SUITE_CLIENT_ERROR_CODES`.

### Minor Changes

- Release the coordinated baukit 0.33.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.33.0
  - @baukit/localization-core@0.33.0
  - @baukit/type-guards@0.33.0

## 0.32.0

### Minor Changes

- Release the coordinated baukit 0.32.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.32.0
  - @baukit/localization-core@0.32.0
  - @baukit/type-guards@0.32.0

## 0.31.0

- Breaking: tickets with duplicate JSON keys or non-integer numbers are rejected, matching Rust. `kid` length counts UTF-8 bytes. `manageUrl` rejects backslashes and ports above 65535.
- `SuiteSession` validates the server authorize URL; `authorizeUrlPolicy.allowedOrigins` pins its origin.

### Minor Changes

- Release the coordinated baukit 0.31.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.31.0
  - @baukit/localization-core@0.31.0
  - @baukit/type-guards@0.31.0

## 0.30.6

### Patch Changes

- Release the coordinated baukit 0.30.6 train.
- Updated dependencies
  - @baukit/integrations-client@0.30.6
  - @baukit/localization-core@0.30.6
  - @baukit/type-guards@0.30.6

## 0.30.5

### Patch Changes

- Release the coordinated baukit 0.30.5 train.
- Updated dependencies
  - @baukit/integrations-client@0.30.5
  - @baukit/localization-core@0.30.5
  - @baukit/type-guards@0.30.5

## 0.30.4

### Patch Changes

- Release the coordinated baukit 0.30.4 train.
- Updated dependencies
  - @baukit/integrations-client@0.30.4
  - @baukit/localization-core@0.30.4
  - @baukit/type-guards@0.30.4

## 0.30.3

### Patch Changes

- Release the coordinated baukit 0.30.3 train.
- Updated dependencies
  - @baukit/integrations-client@0.30.3
  - @baukit/localization-core@0.30.3
  - @baukit/type-guards@0.30.3

## 0.30.2

### Patch Changes

- Release the coordinated baukit 0.30.2 train.
- Updated dependencies
  - @baukit/integrations-client@0.30.2
  - @baukit/localization-core@0.30.2
  - @baukit/type-guards@0.30.2

## 0.30.1

### Patch Changes

- Release the coordinated baukit 0.30.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.30.1
  - @baukit/localization-core@0.30.1
  - @baukit/type-guards@0.30.1

## 0.30.0

### Minor Changes

- Release the coordinated baukit 0.30.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.30.0
  - @baukit/localization-core@0.30.0
  - @baukit/type-guards@0.30.0

## 0.29.0

### Minor Changes

- Release the coordinated baukit 0.29.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.29.0
  - @baukit/localization-core@0.29.0
  - @baukit/type-guards@0.29.0

## 0.28.8

### Patch Changes

- Release the coordinated baukit 0.28.8 train.
- Updated dependencies
  - @baukit/integrations-client@0.28.8
  - @baukit/localization-core@0.28.8
  - @baukit/type-guards@0.28.8

## 0.28.7

### Patch Changes

- Release the coordinated baukit 0.28.7 train.
- Updated dependencies
  - @baukit/integrations-client@0.28.7
  - @baukit/localization-core@0.28.7
  - @baukit/type-guards@0.28.7

## 0.28.6

### Patch Changes

- Release the coordinated baukit 0.28.6 train.
- Updated dependencies
  - @baukit/integrations-client@0.28.6
  - @baukit/localization-core@0.28.6
  - @baukit/type-guards@0.28.6

## 0.28.5

### Patch Changes

- Release the coordinated baukit 0.28.5 train.
- Updated dependencies
  - @baukit/integrations-client@0.28.5
  - @baukit/localization-core@0.28.5
  - @baukit/type-guards@0.28.5

## 0.28.4

### Patch Changes

- `switchSuiteAccount` documents that `logout` must stay on the page and force re-authentication, for example `BrowserSessionClient.logout({ endIdpSession: false })`.
- Release the coordinated baukit 0.28.4 train.
- Updated dependencies
  - @baukit/integrations-client@0.28.4
  - @baukit/localization-core@0.28.4
  - @baukit/type-guards@0.28.4

## 0.28.3

### Patch Changes

- Release the coordinated baukit 0.28.3 train.
- Updated dependencies
  - @baukit/integrations-client@0.28.3
  - @baukit/localization-core@0.28.3
  - @baukit/type-guards@0.28.3

## 0.28.2

### Patch Changes

- Release the coordinated baukit 0.28.2 train.
- Updated dependencies
  - @baukit/integrations-client@0.28.2
  - @baukit/localization-core@0.28.2
  - @baukit/type-guards@0.28.2

## 0.28.1

### Patch Changes

- Release the coordinated baukit 0.28.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.28.1
  - @baukit/localization-core@0.28.1
  - @baukit/type-guards@0.28.1

## 0.28.0

### Minor Changes

- Release the coordinated baukit 0.28.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.28.0
  - @baukit/localization-core@0.28.0
  - @baukit/type-guards@0.28.0

## 0.27.4

### Patch Changes

- Release the coordinated baukit 0.27.4 train.
- Updated dependencies
  - @baukit/integrations-client@0.27.4
  - @baukit/localization-core@0.27.4
  - @baukit/type-guards@0.27.4

## 0.27.3

### Patch Changes

- Release the coordinated baukit 0.27.3 train.
- Updated dependencies
  - @baukit/integrations-client@0.27.3
  - @baukit/localization-core@0.27.3
  - @baukit/type-guards@0.27.3

## 0.27.2

### Patch Changes

- Release the coordinated baukit 0.27.2 train.
- Updated dependencies
  - @baukit/integrations-client@0.27.2
  - @baukit/localization-core@0.27.2
  - @baukit/type-guards@0.27.2

## 0.27.1

### Patch Changes

- Release the coordinated baukit 0.27.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.27.1
  - @baukit/localization-core@0.27.1
  - @baukit/type-guards@0.27.1

## 0.27.0

### Minor Changes

- Release the coordinated baukit 0.27.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.27.0
  - @baukit/localization-core@0.27.0
  - @baukit/type-guards@0.27.0

## 0.26.7

### Patch Changes

- Release the coordinated baukit 0.26.7 train.
- Updated dependencies
  - @baukit/integrations-client@0.26.7
  - @baukit/localization-core@0.26.7
  - @baukit/type-guards@0.26.7

## 0.26.6

### Patch Changes

- Release the coordinated baukit 0.26.6 train.
- Updated dependencies
  - @baukit/integrations-client@0.26.6
  - @baukit/localization-core@0.26.6
  - @baukit/type-guards@0.26.6

## 0.26.5

### Patch Changes

- Release the coordinated baukit 0.26.5 train.
- Updated dependencies
  - @baukit/integrations-client@0.26.5
  - @baukit/localization-core@0.26.5
  - @baukit/type-guards@0.26.5

## 0.26.4

### Patch Changes

- Release the coordinated baukit 0.26.4 train.
- Updated dependencies
  - @baukit/integrations-client@0.26.4
  - @baukit/localization-core@0.26.4
  - @baukit/type-guards@0.26.4

## 0.26.3

### Patch Changes

- Release the coordinated baukit 0.26.3 train.
- Updated dependencies
  - @baukit/integrations-client@0.26.3
  - @baukit/localization-core@0.26.3
  - @baukit/type-guards@0.26.3

## 0.26.2

### Patch Changes

- Release the coordinated baukit 0.26.2 train.
- Updated dependencies
  - @baukit/integrations-client@0.26.2
  - @baukit/localization-core@0.26.2
  - @baukit/type-guards@0.26.2

## 0.26.1

### Patch Changes

- Release the coordinated baukit 0.26.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.26.1
  - @baukit/localization-core@0.26.1
  - @baukit/type-guards@0.26.1

## 0.26.0

### Minor Changes

- Release the coordinated baukit 0.26.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.26.0
  - @baukit/localization-core@0.26.0
  - @baukit/type-guards@0.26.0

## 0.25.2

### Patch Changes

- Release the coordinated baukit 0.25.2 train.
- Updated dependencies
  - @baukit/integrations-client@0.25.2
  - @baukit/localization-core@0.25.2
  - @baukit/type-guards@0.25.2

## 0.25.1

### Patch Changes

- Release the coordinated baukit 0.25.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.25.1
  - @baukit/localization-core@0.25.1
  - @baukit/type-guards@0.25.1

## 0.25.0

### Minor Changes

- Release the coordinated baukit 0.25.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.25.0
  - @baukit/localization-core@0.25.0
  - @baukit/type-guards@0.25.0

## 0.24.0

### Minor Changes

- Release the coordinated baukit 0.24.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.24.0
  - @baukit/localization-core@0.24.0
  - @baukit/type-guards@0.24.0

## 0.23.0

### Minor Changes

- Release the coordinated baukit 0.23.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.23.0
  - @baukit/localization-core@0.23.0
  - @baukit/type-guards@0.23.0

## 0.22.0

### Minor Changes

- Release the coordinated baukit 0.22.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.22.0
  - @baukit/localization-core@0.22.0
  - @baukit/type-guards@0.22.0

## 0.21.0

### Minor Changes

- Release the coordinated baukit 0.21.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.21.0
  - @baukit/localization-core@0.21.0
  - @baukit/type-guards@0.21.0

## 0.20.0

### Minor Changes

- Release the coordinated baukit 0.20.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.20.0
  - @baukit/localization-core@0.20.0
  - @baukit/type-guards@0.20.0

## 0.19.2

### Changed

- `SuiteTransport.request` now returns `Promise<unknown>` and has no type parameter. `SuiteClient` validates every response with `@baukit/type-guards` and rejects with the new `SuiteResponseError` (code `suite_unavailable`) on a shape mismatch. Public `SuiteClient` return types are unchanged.
- Migration: drop the type parameter and any `as T` cast in custom transports and test fakes. A fetch-based transport returns `response.json()` as is.

### Patch Changes

- Release the coordinated baukit 0.19.2 train.
- Updated dependencies
  - @baukit/integrations-client@0.19.2
  - @baukit/localization-core@0.19.2
  - @baukit/type-guards@0.19.2

## 0.19.1

### Patch Changes

- Release the coordinated baukit 0.19.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.19.1
  - @baukit/localization-core@0.19.1
  - @baukit/type-guards@0.19.1

## 0.19.0

### Minor Changes

- Release the coordinated baukit 0.19.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.19.0
  - @baukit/localization-core@0.19.0
  - @baukit/type-guards@0.19.0

## 0.18.3

### Patch Changes

- Release the coordinated baukit 0.18.3 train.
- Updated dependencies
  - @baukit/integrations-client@0.18.3
  - @baukit/localization-core@0.18.3

## 0.18.2

### Patch Changes

- Release the coordinated baukit 0.18.2 train.
- 60a8718: `OrganizationSummary` gains the required `ssoConnectionActive` and `directorySyncActive` booleans from the hub's organization summary (Schlüsselbund C34.F).
- Updated dependencies
  - @baukit/integrations-client@0.18.2
  - @baukit/localization-core@0.18.2

## 0.18.1

### Patch Changes

- Release the coordinated baukit 0.18.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.18.1
  - @baukit/localization-core@0.18.1

## 0.18.0

### Minor Changes

- Release the coordinated baukit 0.18.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.18.0
  - @baukit/localization-core@0.18.0

## 0.17.1

### Patch Changes

- Release the coordinated baukit 0.17.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.17.1
  - @baukit/localization-core@0.17.1

## 0.17.0

### Minor Changes

- Release the coordinated baukit 0.17.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.17.0
  - @baukit/localization-core@0.17.0

## 0.16.0

### Minor Changes

- Release the coordinated baukit 0.16.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.16.0
  - @baukit/localization-core@0.16.0

## 0.15.0

### Minor Changes

- Release the coordinated baukit 0.15.0 train.

### Patch Changes

- 673d7d0: `catalogFeatureKeys`, `featureKeyDrift` and `assertFeatureKeysMatch` count keys from a plan's `organizationProducts` as well as `includedProducts`. A missing or `null` list grants nothing; a list that is not an array fails as `PlanCatalogError`. A product that receives an organization-only key, such as `hebkit.trainer`, must now declare it.
- Updated dependencies
  - @baukit/integrations-client@0.15.0
  - @baukit/localization-core@0.15.0

## 0.14.1

### Patch Changes

- Release the coordinated baukit 0.14.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.14.1
  - @baukit/localization-core@0.14.1

## 0.14.0

### Minor Changes

- Release the coordinated baukit 0.14.0 train.
- d905e54: Breaking: `verifyTicket` accepts the optional `billing` claim from Schlüsselbund C18 and returns it as `TicketClaims.billing` with `BillingChannel` and `BillingClaim`. A `null` claim, unknown fields, `soldBy` outside `app_store` and `play_store`, and `manageUrl` outside `web` or without an HTTP(S) host fail as `ticket_invalid`. Code that builds `TicketClaims` literals needs the new optional field in mind.
- a51da45: Breaking: `CreditBalance` mirrors the bucketed balance of Schlüsselbund C21: `suiteSubject`, `wallet`, `revision`, `total`, `grant: { available, expiresAt: number | null }` and `packs: { available, expiresAt }[]`. `available`, `pools`, `CreditPool`, `grant.granted`, `grant.used` and `packs[].remaining` are removed. Read `total` instead of `available` and `packs[].available` instead of `remaining`.
- 4b3b6ac: Adds `catalogFeatureKeys`, `featureKeyDrift`, `assertFeatureKeysMatch` and `PlanCatalogError`, which compare a product's declared feature keys with the recorded hub plan catalog in `fixtures/plans/v1/catalog.json`, matching the `baukit-suite` helper.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.14.0
  - @baukit/localization-core@0.14.0

## 0.13.0

### Minor Changes

- Release the coordinated baukit 0.13.0 train.
- 1d2c3b4: `OrganizationSummary` gains an optional `name`, the organization's display name. A hub before Schlüsselbund C16 omits it. New `OrganizationRole`, `SubjectOrganization` and `SubjectOrganizationPage` types mirror `GET /platform/v1/accounts/{suiteSubject}/organizations`.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.13.0
  - @baukit/localization-core@0.13.0

## 0.12.2

### Patch Changes

- Release the coordinated baukit 0.12.2 train.
- Updated dependencies
  - @baukit/integrations-client@0.12.2
  - @baukit/localization-core@0.12.2

## 0.12.1

### Patch Changes

- Release the coordinated baukit 0.12.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.12.1
  - @baukit/localization-core@0.12.1

## 0.12.0

### Minor Changes

- Release the coordinated baukit 0.12.0 train.

### Patch Changes

- 5e4c629: Add platform event type and payload types, including `organization.updated` and `credits.changed`, plus credit balance, reservation and organization summary types matching the hub's `/platform/v1` responses.
- Updated dependencies
  - @baukit/integrations-client@0.12.0
  - @baukit/localization-core@0.12.0

## 0.11.3

### Patch Changes

- Release the coordinated baukit 0.11.3 train.
- Updated dependencies
  - @baukit/integrations-client@0.11.3
  - @baukit/localization-core@0.11.3

## 0.11.2

### Patch Changes

- Release the coordinated baukit 0.11.2 train.
- Updated dependencies
  - @baukit/integrations-client@0.11.2
  - @baukit/localization-core@0.11.2

## 0.11.1

### Patch Changes

- Release the coordinated baukit 0.11.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.11.1
  - @baukit/localization-core@0.11.1

## 0.11.0

- Load the packed entitlements export under CommonJS with its declared runtime dependencies.

- Add `suiteAuthorizeUrl` and `validateSuiteAuthorizePeer` for per-peer hosted consent URLs with preserved paths and unchanged suite query parameters.
- Trim trailing slashes from the default peer web URL before appending `/suite/authorize`.
- Publish the entitlement verifier for CommonJS consumers as well as ES modules.
- Add `@baukit/suite-client/entitlements` for offline Ed25519 ticket verification on web and Hermes.

### Minor Changes

- f6c8a8f: Add validated per-peer hosted consent URLs with `suiteAuthorizeUrl` and
  `validateSuiteAuthorizePeer`. Preserve configured paths and existing suite query
  parameters. Local consent remains the default.
- 68d0db3: Add the entitlements subpath for offline hub ticket verification on web and React Native without WebCrypto.
- Release the coordinated baukit 0.11.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.11.0
  - @baukit/localization-core@0.11.0

## 0.10.32

### Patch Changes

- Release the coordinated baukit 0.10.32 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.32
  - @baukit/localization-core@0.10.32

## 0.10.31

### Patch Changes

- Release the coordinated baukit 0.10.31 train.

## 0.10.30

### Patch Changes

- Release the coordinated baukit 0.10.30 train.

## 0.10.29

### Patch Changes

- Release the coordinated baukit 0.10.29 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.29
  - @baukit/localization-core@0.10.29

## 0.10.28

### Patch Changes

- Release the coordinated baukit 0.10.28 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.28
  - @baukit/localization-core@0.10.28

## 0.10.27

### Patch Changes

- Release the coordinated baukit 0.10.27 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.27
  - @baukit/localization-core@0.10.27

## 0.10.26

### Patch Changes

- Release the coordinated baukit 0.10.26 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.26
  - @baukit/localization-core@0.10.26

## 0.10.25

### Patch Changes

- Release the coordinated baukit 0.10.25 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.25
  - @baukit/localization-core@0.10.25

## 0.10.24

### Patch Changes

- Release the coordinated baukit 0.10.24 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.24
  - @baukit/localization-core@0.10.24

## 0.10.23

### Patch Changes

- Release the coordinated baukit 0.10.23 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.23
  - @baukit/localization-core@0.10.23

## 0.10.22

### Patch Changes

- Release the coordinated baukit 0.10.22 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.22
  - @baukit/localization-core@0.10.22

## 0.10.21

### Patch Changes

- Release the coordinated baukit 0.10.21 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.21
  - @baukit/localization-core@0.10.21

## 0.10.20

### Patch Changes

- Release the coordinated baukit 0.10.20 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.20
  - @baukit/localization-core@0.10.20

## 0.10.19

### Patch Changes

- Release the coordinated baukit 0.10.19 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.19
  - @baukit/localization-core@0.10.19

## 0.10.18

### Patch Changes

- Release the coordinated baukit 0.10.18 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.18
  - @baukit/localization-core@0.10.18

## 0.10.17

### Patch Changes

- Release the coordinated baukit 0.10.17 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.17
  - @baukit/localization-core@0.10.17

## 0.10.16

### Patch Changes

- Release the coordinated baukit 0.10.16 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.16
  - @baukit/localization-core@0.10.16

## 0.10.15

### Patch Changes

- Release the coordinated baukit 0.10.15 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.15
  - @baukit/localization-core@0.10.15

## 0.10.14

### Patch Changes

- Release the coordinated baukit 0.10.14 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.14
  - @baukit/localization-core@0.10.14

## 0.10.13

- Export `SUITE_ERROR_CODES` and `SuiteErrorCode`, checked against the shared Rust fixture.

- Preserve server error details in failed authorization states and export `suiteErrorDetails`.

### Patch Changes

- Release the coordinated baukit 0.10.13 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.13
  - @baukit/localization-core@0.10.13

## 0.10.12

### Patch Changes

- Release the coordinated baukit 0.10.12 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.12
  - @baukit/localization-core@0.10.12

## 0.10.11

### Patch Changes

- Release the coordinated baukit 0.10.11 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.11
  - @baukit/localization-core@0.10.11

## 0.10.10

### Patch Changes

- Release the coordinated baukit 0.10.10 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.10
  - @baukit/localization-core@0.10.10

## 0.10.9

- Keep the connection notice from `SuiteLinkedMachine` when the redirect completes but the product `refresh` rejects. The link already exists, so a failed list reload no longer shows an error notice.

### Patch Changes

- Release the coordinated baukit 0.10.9 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.9
  - @baukit/localization-core@0.10.9

## 0.10.8

### Patch Changes

- Release the coordinated baukit 0.10.8 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.8
  - @baukit/localization-core@0.10.8

## 0.10.7

### Patch Changes

- Release the coordinated baukit 0.10.7 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.7
  - @baukit/localization-core@0.10.7

## 0.10.6

### Patch Changes

- Release the coordinated baukit 0.10.6 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.6
  - @baukit/localization-core@0.10.6

## 0.10.5

### Patch Changes

- Release the coordinated baukit 0.10.5 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.5
  - @baukit/localization-core@0.10.5

## 0.10.4

- Keep the peer and completed request id on the failed state when a connection succeeds but its list refresh fails. Clear the completion on a later list load.

### Patch Changes

- Release the coordinated baukit 0.10.4 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.4
  - @baukit/localization-core@0.10.4

## 0.10.3

- Keep the peer and completed request id on the ready state returned by `ConnectedApps.connect`. Clear that completion on a later list load.
- Test one code redemption and one announcement when native completion and the redirect handler both fire.

### Patch Changes

- Release the coordinated baukit 0.10.3 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.3
  - @baukit/localization-core@0.10.3

## 0.10.2

- Read the npm 12 `npm pack --json` format in the publish check. The 0.10.1 npm publish stopped on it, so 0.10.2 is the first release with installable peers.

### Patch Changes

- Release the coordinated baukit 0.10.2 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.2
  - @baukit/localization-core@0.10.2

## 0.10.1

- Declare sibling Baukit packages as versioned peers so npm consumers can install the package. Keep workspace links in development dependencies.
- Check packed dependency specifiers before publishing and in CI.

### Patch Changes

- Release the coordinated baukit 0.10.1 train.
- Updated dependencies
  - @baukit/integrations-client@0.10.1
  - @baukit/localization-core@0.10.1

## 0.10.0

- Add the dependency-free peers subpath with validated metadata and sorted native query schemes in ESM and CommonJS builds.
- Add the headless suite API client, OAuth session handling, state machines, URL guards and en/de/es messages.

### Minor Changes

- Release the coordinated baukit 0.10.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/integrations-client@0.10.0
  - @baukit/localization-core@0.10.0
