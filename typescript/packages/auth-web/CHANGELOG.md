# @baukit/auth-web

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

### Added

- A session renewal refused with `profile_erased` (read from the backend error envelope) reports the erased account in `erased`. `BrowserSessionClient.onOtherProfileErased` notifies a page that closed too early on the next start.
- `subscribeFailure(listener)` on the OIDC, Clerk and WorkOS clients reports each distinct failure once that a retry hides and that neither the network nor a sign-out explains. The report holds names, codes, a status and stack frames, never a message or a token. A request refused with a 4xx, such as a wrong issuer, is reported with its status. 401, 408, 425, 429, a used code and an answer that is not JSON stay silent.
- `subscribeFailure` also tells about a 4xx without JSON, such as the page of a proxy (`OidcError refresh_failed 403 not_json`), a refused code (`OidcError token_exchange_failed 400`) and a 401 whose body names neither `session_expired` nor `profile_erased`. The sign-in behaves as before.
- A sign-out answer of the wrong shape is reported as `OidcError invalid_logout_response`. The sign-out goes on.

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.55.0
  - @baukit/async@0.55.0
  - @baukit/type-guards@0.55.0

## 0.54.0

### Added

- `login({ returnRoute })` stores a page with a one-time code in an encrypted backend cookie during sign-in, and `takeReturnRoute()` returns it afterwards, waiting at most 2 seconds. A backend without the route opens the start page as before.
- `freshLogin` on login options asks the identity provider for a new sign-in even when a session is open.

### Fixed

- A return page kept during sign-in no longer opens when another tab signed out or signed in with a different account before the app took it. Renewing the token of the same account keeps it.

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.54.0
  - @baukit/async@0.54.0
  - @baukit/type-guards@0.54.0

## 0.53.0

### Added

- `onOtherProfileErased()` on `BrowserSessionClient` tells which profile another tab erased when that news arrives after the next sign-in. Before, the tab dropped it, and the data of the erased account stayed on the device. The session of the tab goes on, and `onSessionExpired()` stays silent. Pass the profile to `ErasedProfileReports.report` of `@baukit/data-contracts`.
- `browserSessionEnvironment()` returns the environment that `BrowserSessionClient` uses by default. Spread it to replace one part, such as `fetch`.
- `locale: () => string | undefined` in the configuration of `BrowserSessionClient` and `OidcClient`. Each sign-in calls it and sends the answer as `ui_locales`, so the sign-in page opens in the language of the app. Before, it opened in the language of the browser. A function that throws or returns no language tag never stops a sign-in. Keycloak needs `internationalizationEnabled` and the language in `supportedLocales`.

### Fixed

- `BrowserSessionClient` no longer ends the session of the next person when a tab of a version before 0.51.4 reports an older end late. Such a tab does not say which sign-in it means, so this tab asks the backend and ends the session only on a 401. While the backend cannot be reached, the session goes on, and the next refresh asks again. A sign-out by the person in the old tab still ends the session at once. An account that a tab of this version erased stays signed out in the other tabs too, also when one of them was asking the backend at that moment. `localStorage[<storageKeyPrefix>:session-cleared]` marks that.

- `ClerkWebClient` no longer signs the person out when the page loads while Clerk cannot be reached and the browser holds no session cookie of Clerk. The SDK then reports that nobody is signed in. `handleCallback()` and `accessToken()` now reject with a retryable `refresh_failed`, `logout()` with `logout_failed`, and `account()` keeps its answer. The next call asks Clerk again and goes on with the session, without a reload of the page. The same holds when the network returns while the page loads, when a token arrives after a `logout()` that failed with `logout_failed`, and when Clerk answers a sign-out in another tab with a 403 or a 500. In these cases the SDK reports nobody while Clerk still has the session. The account now stays signed in until Clerk ends the session, and the next `logout()` asks Clerk again.
- `ClerkWebClient` starts a new attempt when a request of Clerk's SDK got no answer for 45 seconds while the SDK loaded. The same holds for a token request without an answer. `accessToken()` still rejects after 15 seconds, and a later call gets the token of a request that took longer. Before, `accessToken()`, `login()` and `logout()` failed until the page loaded again.
- `ClerkWebClient` and `WorkOsWebClient` no longer report `refresh_rejected` during the person's own `logout()`. A token call that the provider refused in that time ended the session with this reason, and the app showed it as an expired session.

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.53.0
  - @baukit/async@0.53.0
  - @baukit/type-guards@0.53.0

## 0.52.0

### Fixed

- `BrowserSessionClient.clearSession({ reason: 'profile_erased', erased })` asks the backend in the background to delete the session cookie, so an erased account leaves no cookie in the browser. A failure is not reported, and the cookie of a new sign-in stays.
- A late refusal of an old session no longer removes the cookie of a new sign-in, together with the `baukit-auth` of this release. The backend leaves the cookie alone when it refuses a refresh.
- `ClerkWebClient.login()` also names the redirect URI for a new account. Before, someone who created an account on the page of Clerk came back to the page they had left instead of the redirect URI.
- `OidcError` is the class that `@baukit/auth-native` exports too. Before, each package had its own, and in the web build of a mobile app the functions of `@baukit/auth-native` did not know the errors of the browser client. The app then showed `OIDC login failed.` for each of them, renewed a refused session again and again, and did not open the saved profile during an outage.
- `ClerkWebClient` rejects with an `OidcError`, no longer with the errors of Clerk. `handleCallback()` and `accessToken()` reject with a retryable `refresh_failed` and `login()` with a retryable `authorization_failed` when Clerk cannot be reached or gives no answer within 15 seconds. When Clerk says that the session is over, `accessToken()` resolves `undefined` and emits `refresh_rejected`.
- `WorkOsWebClient` no longer looks signed out when the page loads while WorkOS cannot be reached. `handleCallback()` and `accessToken()` reject with a retryable `refresh_failed` for a browser that had an account, and `login()` rejects with an `OidcError`. `logout()` rejects with `logout_failed` then, because AuthKit would sign the account in again at the next page load.
- `WorkOsWebClient` notices at once that another tab signed in another user, also while WorkOS cannot be reached. It emits `account_changed`, `accessToken()` never resolves to a token of the user before, and `logout()` rejects with `logout_failed` until WorkOS confirms the new user. Before, the tab kept the user before until its next refresh got an answer.
- `WorkOsWebClient.handleCallback()` rejects with `token_exchange_failed` when WorkOS did not finish the sign-in of this tab, because it refused the code or could not be reached. AuthKit does not tell which of the two it was. An account from before stays signed in. Before, it resolved `false`, as on a page without a sign-in.
- `WorkOsWebClient.handleCallback()` rejects with `authorization_failed` and the `reason` `access_denied` or `other` when the person declined or WorkOS refused the sign-in of this tab, and takes the answer out of the address. A link with an `error` that this tab did not ask for only leaves the address. Before, nobody learned why the sign-in ended, and without `takeCallback()` the answer stayed in the address.
- A sign-in that another tab finishes, for example through the link of a confirmation mail, no longer ends in an error in both tabs. The first tab starts the same sign-in once more and is signed in without a second password. A tab that gets an answer but started no sign-in drops it, and `handleCallback()` resolves `false`. Before, it rejected with `callback_state_mismatch`.

### Added

- `ClerkWebClient` and `WorkOsWebClient` have `account()`, as `BrowserSessionClient` does. It names the account that signed in last and was not signed out, also while the provider cannot be reached. The clients keep the user ID in `localStorage`, without a token. `hasSession()` is `true` for this account from the start of the page, until the provider refuses it.
- `opensRegistration()` on `BrowserSessionClient` and `OidcClient` tells that `handleCallback()` opens the registration form instead of finishing a sign-in. Read it before that call and show "Opening registration".
- `WorkOsWebClient.takeCallback()` starts the sign-in with the answer of WorkOS and takes it out of the address at once. Call it before a router loads that reads the address then, such as Expo Router. Before, the router wrote `code` and `state` back after the sign-in.
- `routedSessionEnvironment(redirectUri)` for apps whose router reads the address when it loads, such as Expo Router. Call it before the router loads and pass the result to `BrowserSessionClient`. Before, the router wrote `code` and `state` back into the address after the sign-in.
- `logout({ endIdpSession: 'always' })` opens the sign-out page of the provider also when the backend had no session. `thenLogin` starts another sign-in afterwards, for example `{ entry: 'register' }`. `postLogoutRedirectUri` names the address the provider returns to, by default `redirectUri`.
- `WorkOsWebClient.logout({ thenLogin })` opens the sign-in page of WorkOS after the sign-out. It takes no `entry`.
- `OidcError.reason` says why the provider refused a sign-in: `already_signed_in`, `access_denied` or `other`. `code` stays `authorization_failed`. `already_signed_in` means that the browser has a session at the provider, so the next plain sign-in goes through without a password.

### Changed

- Breaking: `clearSession({ reason: 'profile_erased', erased })` requires `erased`. Without it a listener cannot tell whose data to delete, because the client has no session any more when it runs. In `onProfileErased` pass `{ profileId: context.subject, account: context.refusedAccount }`. After an account deletion in the app pass `{ profileId }`. A call without types that leaves it out still ends the session.
- The message of `invalid_token_response` is `The sign-in service returned an invalid token response.`, the same as in `@baukit/auth-native`. `OidcErrorCode` has the codes of both packages.
- `localStorage[<storageKeyPrefix>:force-login]` holds the time of the sign-out. It was `1`.
- `sessionStorage` has the new flags `<storageKeyPrefix>:sign-in-repeated` and `<storageKeyPrefix>:sign-in-answered-elsewhere`.
- `OidcClient.continueLogin()` goes on after `completeCallback()` rejected: it opens the registration form for a person who is not signed in at the provider, and starts a sign-in again that ended with `already_signed_in`. `BrowserSessionClient` calls it on its own.
- `login({ entry: 'register' })` first asks the provider with `prompt=none` whether the browser is signed in there. If it is, `handleCallback()` rejects with the reason `already_signed_in` and signs nobody in. Before, the link of the confirmation mail ended at an error page of Keycloak. No other sign-in asks. The app shows for a moment between the question and the form.
- `OidcClientEnvironment.navigate` gets `{ replace: true }` as its second argument for the registration form after the question. An environment of your own that ignores it leaves one more entry in the history.
- The client waits 10 seconds at most for the discovery document of the provider and then rejects with `discovery_failed`.

### Minor Changes

- Release the coordinated baukit 0.52.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.52.0
  - @baukit/async@0.52.0
  - @baukit/type-guards@0.52.0

## 0.51.4

### Fixed

- `BrowserSessionClient` no longer reports a sign-in when the session ended before the callback was done.
- A call for a token never gets the token of a session that began later.
- `logout()` of `BrowserSessionClient` ends the backend session first and signs out this tab and the others only when that worked. It repeats a 429 or 5xx twice and waits as long as `Retry-After` says, up to 5 seconds. When the session did not end, it rejects with `logout_failed` and the account stays signed in, in this tab, in the other tabs and after a reload. Before, the app looked signed out while the session went on. `ClerkWebClient` and `WorkOsWebClient` follow the same order. AuthKit for WorkOS does not report a failed logout request, so there the session at WorkOS can go on while this device is signed out.
- A second `logout()` during a running one gets its result, and only the first `onSignedOut` runs. With WorkOS the second call rejected although the account was signed out.
- A sign-in waits for a logout or a refresh of another tab, for 45 seconds at most. Before, the late answer to the old logout deleted the cookie of the new session, and the new account was signed out at its next refresh.
- `logout()` sends no further attempt after its 45 seconds, also when the device slept in between. Before, a tab that woke up later could end the session of a person who had signed in again.
- `logout()` rejects with `logout_failed` when another tab only called `clearSession()` and the backend never confirmed the end. Before, it resolved `false` and ran `onSignedOut` while the session could go on. The tabs have no token then, and a later `logout()` tries again.
- With Clerk and WorkOS, an account that signs in during the sign-out of another one stays signed in, gets `account_changed`, and can sign out on its own. Before, its `logout()` got the result of the old one.
- When another account signs in before the logout is done, also between two attempts, `logout()` resolves `false` and that account stays signed in. `onSignedOut` does not run then, because the listeners already got `account_changed`. Do not sign the app out after `logout()` returns, only in `onSignedOut`.
- A refresh in one tab no longer brings back a session that another tab ended in the meantime with `clearSession()`, an expiry or `profile_erased`. When the account hint is gone after the answer, the tab follows the message of the other tab. If no message comes within 2 seconds, it signs out with the reason `signed_out`. Before, the account came back in every tab, also after an erasure.
- `clearSession()` stops a sign-in of the same tab that still waits for another tab. `handleCallback()` then resolves `false`.
- A sign-in that a reload stopped is reported once. The next `handleCallback()` rejects with `token_exchange_failed`. Before, the page showed the account from before without a word. Show an error, and keep that account.
- `logout()` called inside its own `onSignedOut` resolves `false`. Before, it waited for itself forever. This also holds for the Clerk and WorkOS web clients. When the same person signed in again in another tab meanwhile, `BrowserSessionClient.logout()` ends that new session.
- With Clerk and WorkOS, `logout()` during the `onSignedOut` of an earlier logout works for somebody who signed in since. Before, it resolved `false` and that session went on.
- With Clerk and WorkOS, an account that signs in after `clearSession()` or an expiry stays signed in when the answer to an older logout arrives. A WorkOS token call that is refused late no longer ends the session of the next account.
- A counter in `localStorage` that is negative, larger than the other tabs can have written or too large to count on starts again.

### Changed

- The code exchange of `handleCallback()` lasts 20 seconds at most and then rejects with `token_exchange_failed`.
- `localStorage` has the new key `<storageKeyPrefix>:session-ended`, a counter without account data. So is the new key `<storageKeyPrefix>:session-sign-in`.
- `sessionStorage` has the new key `<storageKeyPrefix>:unfinished-sign-in` while the backend has not answered a sign-in. Its value is a flag, not the code or the verifier.
- One logout attempt lasts 20 seconds at most. `BrowserSessionClient.logout()` settles within 45 seconds, which includes the wait for another tab that refreshes or signs out, but not your `onSignedOut`. The Clerk and WorkOS web clients wait 10 seconds for the SDK to load and 10 for its sign-out. Show that the sign-out is running and disable the button until `logout()` settles.
- Product code that clears `localStorage` signs each tab out at its next refresh, because the account hint is gone. The backend session stays. Call `logout()` to end it.
- Tests that mock the Clerk web SDK need `addListener`, `navigate` and `client: { signedInSessions: [] }` on the mock.
- The package depends on `@baukit/api-runtime`, for types only. A workspace that installs Baukit packages from local files needs an override for it next to the one for `@baukit/async`.

### Added

- `hasCallback()` on `BrowserSessionClient` and `OidcClient` tells whether the page came back from the provider and `handleCallback()` has yet to finish the sign-in. Read it before `handleCallback()`, which removes the parameters from the address, and show "Finishing sign-in" until that call settles. It can take 65 seconds when another tab holds the session.
- `logout({ onSignedOut })`. It runs after the session ended and before the page leaves. Close local data and mark the app signed out there, not before `logout()`. A product that keeps the old order looks signed out after a failed logout and is signed in again on reload. Show an error when `logout()` rejects. The changelog of the generated web and mobile apps lists the files to copy.
- `ClerkWebClient` and `WorkOsWebClient` emit `account_changed`, and Clerk also `signed_out`. Handle `account_changed` by closing the old account's data and loading the profile again, not as a sign-out.
- `clearSession({ reason: 'profile_erased', erased })`. The event carries `erased`. In `onProfileErased` pass `erased: { profileId: context.subject, account: context.refusedAccount }`, and after an account deletion in the app `erased: { profileId }`. Without `erased`, other tabs now get `signed_out` instead of `profile_erased` and keep their local data.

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

### Minor Changes

- Release the coordinated baukit 0.47.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.47.0
  - @baukit/type-guards@0.47.0

## 0.46.0

### Minor Changes

- Breaking: `SilentTokenBroker`, `SilentTokenError`, `completeSilentTokenCallback`, `CALLBACK_MESSAGE` and
  their types are gone. `BrowserSessionClient` signs a user in and renews the token through the product
  backend. Delete the callback page that called `completeSilentTokenCallback`.
- `BrowserSessionClient` emits `onSessionExpired` with the new reason `account_changed` when another tab
  signs in as another account. Before, the tab took the new token and kept showing the old account.
  `getAccessToken()` resolves `undefined` for a call that began under the old account.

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

- `completeSilentTokenCallback` takes a `SilentCallbackWindow`, the part of `Window` it uses.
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

- Retry OIDC discovery and the Clerk and WorkOS SDK load after a failed attempt. Sign-in stayed broken until a page reload.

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

### Minor Changes

- Release the coordinated baukit 0.33.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.33.0

## 0.32.0

- The browser-session refresh POST aborts after `REFRESH_TIMEOUT_MS` (10,000 ms), so a hanging backend cannot hold the cross-tab refresh lock.
- A retryable refresh failure (network, timeout, 429, 5xx) returns the current token while it has not expired, instead of rejecting.

### Minor Changes

- Release the coordinated baukit 0.32.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/type-guards@0.32.0

## 0.31.0

- `BrowserSessionClient` computes token expiry from the backend's `expiresIn` and its own receipt time, so a skewed server clock no longer forces a refresh on every call. `expiresAt` is still read when `expiresIn` is absent.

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

- `BrowserSessionClient.logout()` makes the next login send `prompt=login`, and `logout({ endIdpSession: false })` ends the backend session without navigating to the IdP, so an account switch can start the new login safely.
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

- `BrowserSessionClient.login(options)` and `OidcClient.login(options)` accept `stateDecoration` (segments of ASCII letters and digits placed before the random state nonce, built with `appearanceStateDecoration`) and `entry: 'register'` (sends `prompt=create`). Invalid segments or colors throw before any navigation.

### Patch Changes

- `OidcClient.completeCallback` (and `BrowserSessionClient.handleCallback`) only treat the configured redirect URI (origin and path) as an OIDC callback. App URLs that carry their own `code` or `state` parameters, such as a suite-link return URL, no longer fail with `callback_state_mismatch`.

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

### Major Changes

- Add `BrowserSessionClient` (ADR 0006). It redeems the authorization code through the product
  backend's `/auth/session/{exchange,refresh,logout}` routes with `credentials: 'include'` and
  `X-Baukit-Session: 1`, keeps the access token in memory only, refreshes once on load, coordinates
  refresh across tabs with Web Locks and `BroadcastChannel`, broadcasts sign-out, and keeps only
  `{ subject, signedInAt }` in `localStorage[<prefix>:account]`. A network error, 429 or 5xx on
  refresh is retryable and keeps the account hint; only a 401 signs out.
- `OidcClient` no longer stores, refreshes or reads tokens and no longer touches
  `<prefix>:tokens`. It keeps `discover()` and `login()` and gains `completeCallback()`,
  `requireFreshLogin()`, `confirmFreshLogin()` and `clearTransaction()`. `accessToken()`,
  `handleCallback()`, `hasSession()`, `logout()`, `clearSession()`, `subscribeSessionExpired()`,
  `postLogoutRedirectUri` and `refreshLeewaySeconds` moved to `BrowserSessionClient`. No
  compatibility mode.
- `SessionExpiredReason` drops `refresh_unavailable` and adds `signed_out`. New `OidcErrorCode`
  `logout_failed`.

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

- Add `SilentTokenBroker` for silent multi-product OIDC authorization with in-memory tokens, remembered failures, account binding and explicit popup login. A blocked popup preserves earlier failures, and closing a popup returns `login_required` with reason `interaction_cancelled`.
- Add `completeSilentTokenCallback` and the `CALLBACK_MESSAGE` constant for dedicated callback pages.
- Add optional `SilentAuthorizationWindow.closed` for custom popup environments and the `unsupported_environment` error code for construction outside a browser without an explicit environment.

### Minor Changes

- Release the coordinated baukit 0.11.0 train.
- 7fdf020: Add `SilentTokenBroker` for silent authorization against multiple OIDC realms with PKCE, verified account claims, in-memory token caches and explicit popup login. Blocked popups preserve earlier remembered failures; closed popups return `login_required` with reason `interaction_cancelled`. Custom environments can expose popup closure through optional `SilentAuthorizationWindow.closed`. Construction outside a browser without an explicit environment throws `SilentTokenError` with code `unsupported_environment`. Add `completeSilentTokenCallback` and the `CALLBACK_MESSAGE` constant for same-origin callback pages.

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
- Store `issuedAt` in epoch milliseconds and discard persisted tokens without it.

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
- Isolate session-expired listener errors in the provider adapters. Document Clerk and browser WorkOS re-onboarding requirements.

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

- Pass optional API audience and resource parameters in OIDC authorization requests.
- Add Clerk and WorkOS SDK adapters behind the browser authentication contract.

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

### Patch Changes

- Release the coordinated baukit 0.7.1 train.

## 0.7.0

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

- Release the coordinated baukit 0.5.1 train.

## 0.5.0

### Minor Changes

- 8d268e1: Add a `default` export condition next to `import` on every export except the ESM-only `./vitest` subpaths. Jest and other CommonJS-condition resolvers now find `@baukit/*` without a `moduleNameMapper`. Each package's `test` script packs the package and resolves every export under `require` conditions from the archive.
- Release the coordinated baukit 0.5.0 train.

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

- First public release of `@baukit/auth-web`.
