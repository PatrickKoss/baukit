# @baukit/auth-native

## Unreleased

## 0.56.0

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.56.0
  - @baukit/async@0.56.0
  - @baukit/type-guards@0.56.0

## 0.55.0

### Changed

- Failure reports come from `@baukit/api-runtime`; the public names stay the same.
- `subscribeFailure` of the OIDC and WorkOS clients also tells about failures that stop a sign-in, not only a refresh.
- `subscribeFailure` also tells about a request that the provider refused with a 4xx, such as a wrong issuer, with its status: `OidcError discovery_failed 404`. 408, 425, 429, a used code and an answer that is not JSON stay silent.
- `subscribeFailure` tells about a 401 on the discovery, the code exchange or a Clerk request that doesn't end the session.

### Fixed

- A Clerk session with status `pending` no longer counts as signed in. A bound or stored person stays, `accessToken()` rejects with a retryable `refresh_failed`, and the client recovers once the session is active.

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.55.0
  - @baukit/async@0.55.0
  - @baukit/type-guards@0.55.0

## 0.54.0

### Added

- `freshLogin` on login options asks the identity provider for a new sign-in even when a session is open.
- `subscribeFailure(listener)` on the OIDC, WorkOS and Clerk clients tells about failures that the client hides behind its retries, such as a discovery document with missing fields or a `TypeError` in the Clerk SDK. It tells each distinct failure once and stays silent about the network, outages of the provider and sign-outs. The error holds names, codes, a status and stack frames, never a message, a token or an address.
- `ClerkNativeClient.reportFailure(cause)` sends a failure that your own provider handles to the same listeners.

### Fixed

- Clerk: a client of the SDK without `signedInSessions` counts as a failed load that the provider tries again. Before, the render of the provider threw a `TypeError`.

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.54.0
  - @baukit/async@0.54.0
  - @baukit/type-guards@0.54.0

## 0.53.0

### Fixed

- `ServerProfileSession` keeps an open profile after a lasting error that is no refusal, such as a 404 or an answer that cannot be read, and reports the error with the `profileId`. Before, it closed the profile, and the app closed the local data of the person. A 401, a 403 and another subject still close it.
- Clerk: a person who starts the app while the device is offline stays signed in when the network returns. Before, the SDK knew the session again but did not activate it, so the client reported `refresh_rejected` and the person had to sign in again. The provider now activates the session before the client asks for a token, and tries again when that fails. A session that Clerk ended still signs the person out.
- Clerk: a request that never gets an answer no longer keeps the provider from loading the SDK again. It gives up after 45 seconds and starts the next load. The same holds for a token request without an answer. A call still fails after 15 seconds, and a later one gets the token of a request that took longer. Before, the app had to start again.
- A wrong device clock no longer makes the app renew its token in a loop. With Clerk and WorkOS, a session now ends one token lifetime after the device received the token. Before, `expiresAt` was the time of the server, so a clock that was more than 270 seconds ahead renewed a five-minute token without a pause, and so did a clock that was more than 24.8 days behind.
- WorkOS: a sign-in works when the device clock is ahead by more than the lifetime of the token. Before, the client refused the token. This needs the claim `iat`.
- `scheduleTokenRenewal` makes its first attempt at the earliest 10 seconds after the receipt of the token, and halfway through the lifetime of a token that lives less than a minute. It waits out a delay of more than 24.8 days, and a clock that changes in the meantime does not move the attempt. Pass the new option `issuedAt` from the session. Without it, the 10 seconds count from the call.
- Clerk: a session that was restored without network counts as expired whatever the device clock says, so the app asks Clerk again soon.

### Changed

- `read` of `ServerProfileSession` gets the options for the request as its argument. Hand them to `fetch`. A function with another first parameter no longer compiles.
- `@baukit/auth-native/expo` needs the peer dependencies `expo-linking` and `react-native`.

### Added

- `tokenTiming` also returns `lifetimeMs`, the time from `iat` to `exp`, and `localTokenExpiry` gives the end of a token by the device clock. Both are in `@baukit/auth-native/workos`.
- On Android, `initialize()` finishes a sign-in when the system ended the app while the sign-in page was open. Before, the answer reached a process without the PKCE verifier, and the person had to sign in again. The state and the verifier wait in the secure store for at most ten minutes and work once. `initialize()` can now reject with the error of that sign-in, and a start can wait for the provider.
- `NativeOidcEnvironment.startLink`, `AuthorizationRequest.beforeOpen` and the type `StartedAuthorization`, for a `BrowserFlowPort` of your own. Without `startLink` the client stores nothing.
- `ask(onConfirmed, { passNetworkHold: true })` of `ServerProfileSession` for a press on "Try again". Its first read goes out while network failures hold the API.
- `locale: () => string | undefined` in the configuration of `NativeOidcClient` and `createExpoOidcClient`. Each sign-in calls it and sends the answer as `ui_locales`, so the sign-in page opens in the language of the app. Before, it opened in the language of the browser. A function that throws or returns no language tag never stops a sign-in. Keycloak needs `internationalizationEnabled` and the language in `supportedLocales`.
- `AuthorizationRequest.uiLocales`. A `BrowserFlowPort` of your own must send it as `ui_locales`, or the page keeps the language of the browser.

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.53.0
  - @baukit/async@0.53.0
  - @baukit/type-guards@0.53.0

## 0.52.0

### Fixed

- `subscribeSessionExpired()` tells the end of a session before the next session is published. Before, `NativeOidcClient` for `profile_erased` and `ClerkNativeClient` for every reason waited for the storage first, and a sign-in in that time came before the old end. The listener now runs before the saved session is deleted, also when the deletion fails.
- `OidcError` is the class that `@baukit/auth-web` exports too. In the web build of a mobile app, `safeAuthErrorMessage`, `isTerminalRefreshError`, `scheduleTokenRenewal` and `ServerProfileSession` now know the errors of the browser client. Before, they treated each one as an unknown failure.
- Clerk: a person who was signed in starts without network. Before, `initialize()` rejected when Clerk gave no token, and never returned when the SDK did not load. Now it waits at most 5 seconds and returns the saved session. The provider loads the SDK again until Clerk answers.
- Clerk: a session that Clerk ended, for example a revoked one, now ends in the app too. The saved session holds no token and is erased by a sign-out, another account, a deletion and an expiry.
- A start with an expired OIDC or WorkOS session waits at most 5 seconds for the refresh and then returns the stored session.

### Added

- `subscribeAccountState(client, listener)` and the type `AccountState` give the session and the reason of its end as one state, which never holds both. A client needs `session`, `subscribe` and `subscribeSessionExpired`.
- `@baukit/auth-native/server-profile` with `ServerProfileConfirmation`, `ServerProfileSession` and `forgetConfirmation`. It opens the last confirmed profile while the server cannot answer.
- `new ClerkNativeClient({ storage, storageKey })` keeps the session for a start without network, and `loadFailed(cause)` reports a failed load of the SDK. Without the argument the client saves nothing.
- `NativeOidcClient.signIn({ entry: 'register' })` opens the provider's registration form with `prompt=create`. `AuthorizationRequest.prompt` is `'login' | 'create'`, and the Expo browser flow sends it as given.
  It does not ask first whether the browser is signed in at the provider, see the README.
- `OidcError.reason` says why the provider refused a sign-in: `already_signed_in`, `access_denied` or `other`. `code` stays `authorization_failed`. A custom `BrowserFlowPort` passes it as `reason` of its `error` result.
- Breaking: a custom `BrowserFlowPort` that switches over `AuthorizationRequest.prompt` must handle `'create'`.

### Changed

- Breaking: `clearSession({ reason: 'profile_erased', erased })` requires `erased`. Without it a listener cannot tell whose data to delete, because the client has no session any more when it runs. In `onProfileErased` pass `{ profileId: context.subject, account: context.refusedAccount }`. After an account deletion in the app pass `{ profileId }`. A call without types that leaves it out still ends the session.
- The message of `invalid_token_response` is `The sign-in service returned an invalid token response.`, the same as in `@baukit/auth-web`. `OidcErrorCode` has the codes of both packages.
- The `Provider` of `createClerkExpoClient` renders the app beside `ClerkProvider`, not below it. Hooks of `@clerk/expo` have no context in the app.
- Tests that mock `@clerk/expo` need `getClerkInstance`, and `status`, `on` and `off` on the value of `useClerk`.
- The package uses `@baukit/api-runtime` at run time, no longer for its types only.

### Minor Changes

- Release the coordinated baukit 0.52.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.52.0
  - @baukit/async@0.52.0
  - @baukit/type-guards@0.52.0

## 0.51.4

### Fixed

- A call for a token never gets the token of a session that began later.
- The native Clerk `signOut()` ends the session at Clerk first and signs out this device only when that worked. Otherwise it answers `providerLogout: 'failed'` and `session()` still returns the account.
- `NativeOidcClient.signOut()` rejects and stays signed in when secure storage cannot delete the session.
- When another account signs in before Clerk answers a native `signOut()`, that account stays signed in.
- When another account signs in while secure storage still deletes the old session, a failed delete no longer brings the old account back, and the new account gets no `session-expired` event of the old one. `profile_erased` is still reported, because local data has to go.

### Changed

- Tests that mock the Expo `useClerk` need `client` on the mock.
- The package depends on `@baukit/api-runtime`, for types only. A workspace that installs Baukit packages from local files needs an override for it next to the one for `@baukit/async`.

### Patch Changes

- Release the coordinated baukit 0.51.4 train.
- Updated dependencies
  - @baukit/api-runtime@0.51.4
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

- Fix: `ClerkNativeClient` drops a token that arrives after a sign-out, an erasure or a new sign-in. Before, the
  late token brought the session back. `accessToken` returns `undefined` to the caller that waited for it.
- Fix: `NativeOidcClient` stays signed out when `clearSession` runs while the stored session loads.
- Fix: `NativeOidcClient` runs its secure storage calls one at a time, in order. Before, a refresh whose write
  finished after a sign-out stored the session again, and the next app start restored it.
- Fix: `NativeOidcClient` and the WorkOS client give up on a discovery, token or userinfo request after 15
  seconds. Before, a connection that hung blocked every later `accessToken` call until the app restarted. A
  refresh that times out fails as retryable and keeps the session. `NativeTokenProtocol.exchange` gets an
  optional `AbortSignal` as third argument.
- `PushRegistration.signOff(api)` removes the device after its session ended without `unregister`, for example
  when the provider rejected the refresh. It sends the token and the install secret to the server's sign-off
  route, which takes no access token. A failed request keeps the stored token for the next call. Products with
  push call it from `subscribeSessionExpired` and at each start that finds no session.
- `PushRegistration.unregister` keeps the stored token when its request fails, so `signOff` removes the device
  after an offline sign-out. Before, it forgot the token and the old account's notifications kept coming.

### Minor Changes

- Release the coordinated baukit 0.47.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.47.0
  - @baukit/type-guards@0.47.0

## 0.46.0

- `@baukit/auth-native/account` binds work to one account. `createAccountSession` returns a token only while
  its account is signed in, also after a refresh, and signs out only that account. `PushRegistration` and
  `AccountAnalytics` run one call at a time, and the last account wins.

### Minor Changes

- Release the coordinated baukit 0.46.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.46.0
  - @baukit/type-guards@0.46.0

## 0.45.0

- The Expo storage writes every item with `keychainAccessible: WHEN_UNLOCKED_THIS_DEVICE_ONLY`, so an
  encrypted iOS backup no longer carries a session to another device. `secureStoreOptions` can name
  another value.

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

- Errors that replace a caught error keep it in `cause`.
- New dependency `@baukit/async`. Its `retryableOnce` replaces the internal `SharedLoad`.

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

- Retry OIDC discovery and the first secure storage read after a failed attempt. Sign-in stayed broken until an app restart.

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

### Patch Changes

- Release the coordinated baukit 0.34.1 train.
- Updated dependencies
  - @baukit/type-guards@0.34.1

## 0.34.0

### Minor Changes

- Release the coordinated baukit 0.34.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.34.0

## 0.33.0

- `isTerminalRefreshError(cause)` is exported. It is true for a refresh the provider rejected for good, the case where `scheduleTokenRenewal` stops.

### Minor Changes

- Release the coordinated baukit 0.33.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.33.0

## 0.32.0

- New `scheduleTokenRenewal({ expiresAt, renew })` renews 30 s before expiry, retries with full-jitter backoff from 1 s up to 60 s, and stops on a terminal refresh rejection. It returns a cancel function.
- `accessToken()` returns the current token through a retryable refresh failure while the token has not expired. `{ forceRefresh: true }` still rejects.

### Minor Changes

- Release the coordinated baukit 0.32.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.32.0

## 0.31.0

- A rotated session stays in memory when secure storage fails, and is no longer dropped when the stored session object is replaced by one with the same refresh token.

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

- Add `NativeOidcConfig.refreshOnRestore`. When it is true, `initialize()` refreshes an expired stored session before it resolves. `createWorkOsNativeClient` turns it on.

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

- Cap the refresh window at half the access token lifetime so short-lived tokens do not refresh on every call.
- Store `issuedAt` in epoch milliseconds and discard persisted sessions without it.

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

- Add `profile_erased` to session-expired reasons and accept it in `clearSession`. Plain clearing stays silent.
- Persist fresh OIDC authentication after erasure. The next sign-in requests `prompt=login` until a successful sign-in clears the marker.
- Isolate session-expired listener errors in the Clerk adapter. Document Clerk re-onboarding requirements.

### Minor Changes

- 43021fe: Add the `profile_erased` session-expired reason to `clearSession`. OIDC persists a force-login marker and requests `prompt=login` until a successful sign-in. Clerk and browser WorkOS emit the reason; their provider integrations need fresh authentication and JWT `auth_time` for re-onboarding.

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

- Pass optional API audience and resource parameters through the native browser port and Expo AuthSession.
- Add Clerk hosted Expo sign-in and WorkOS AuthKit public-client PKCE with secure storage, refresh rotation and logout.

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
- Use SecureStore-safe session and force-login keys. Encode default prefixes and reject invalid custom prefixes at construction. Old keys are not migrated.

### Patch Changes

- Release the coordinated baukit 0.7.3 train.

## 0.7.2

### Patch Changes

- Release the coordinated baukit 0.7.2 train.

## 0.7.1

### Patch Changes

- Release the coordinated baukit 0.7.1 train.

## 0.7.0

### Minor Changes

- Release the coordinated baukit 0.7.0 train.

## 0.6.0

### Minor Changes

- be675db: Raised peer floors to the versions Baukit now tests against. `@baukit/ui-tokens` takes ESLint 10 (`eslint ^10.11.0`), so products can leave ESLint 9. The Expo SDK 57 peers are `react-native ^0.86.3`, `expo-auth-session ^57.0.13`, `expo-secure-store ^57.0.4`, `expo-web-browser ^57.0.3`, `expo-sqlite ^57.0.3`, `expo-notifications ^57.0.21`, and `expo-network ^57.0.2`. `@baukit/data-contracts-dexie` needs `dexie ^4.4.6`.
- Release the coordinated baukit 0.6.0 train.

## 0.5.2

### Patch Changes

- Release the coordinated baukit 0.5.2 train.

## 0.5.1

### Patch Changes

- Release the coordinated baukit 0.5.1 train.

## 0.5.0

### Minor Changes

- 8d268e1: Add a `default` export condition next to `import` on every export except the ESM-only `./vitest` subpaths. Jest and other CommonJS-condition resolvers now find `@baukit/*` without a `moduleNameMapper`. Each package's `test` script packs the package and resolves every export under `require` conditions from the archive.
- Release the coordinated baukit 0.5.0 train.
- 118e055: Add a state decoration for themed login pages. `NativeOidcClient.signIn({ stateDecoration })` forwards leading state segments to the browser flow through the new optional `AuthorizationRequest.stateDecoration`. `appearanceStateDecoration({ mode, primaryColor?, secondaryColor? })` builds `ap1.<d|l|s>[.<PRIMARY>.<SECONDARY>]` segments and `decoratedAuthorizationState(segments, entropy)` joins them with a hex nonce of at least 32 random bytes.

  `@baukit/auth-native/expo` exports `createExpoBrowserFlow({ randomBytes })`, the AuthSession browser flow that `createExpoOidcEnvironment` already used. With `randomBytes` it puts the decoration in front of a random nonce. Without `randomBytes`, or when the entropy source or a segment fails, it keeps AuthSession's own state. `ExpoOidcEnvironmentOptions` now accepts `randomBytes`.

  No breaking changes.

## 0.4.0

### Minor Changes

- Release the coordinated baukit 0.4.0 train.

## 0.3.0

### Minor Changes

- Release the coordinated baukit 0.3.0 train.

## 0.2.1

### Patch Changes

- Release the coordinated baukit 0.2.1 train.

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

- First public release of `@baukit/auth-native`.
