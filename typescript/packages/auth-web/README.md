# `@baukit/auth-web`

Browser sign-in for baukit products. `BrowserSessionClient` runs the OIDC authorization-code
redirect with S256 PKCE, hands the code to the product backend's `/auth/session` routes
(`baukit_auth::browser_session::router`), and keeps the access token in memory only. The backend
redeems the code, keeps the refresh token in its session table and sets an HttpOnly
`__Host-` cookie. Design and threat model: [ADR 0006](../../../docs/adr/0006-browser-token-handling.md).

```ts
import { BrowserSessionClient } from '@baukit/auth-web';

const auth = new BrowserSessionClient({
  issuer: 'https://identity.example.com/realms/product/',
  clientId: 'product-web',
  redirectUri: `${window.location.origin}/`,
  apiBaseUrl: 'https://api.example.com',
});

await auth.handleCallback(); // after the IdP redirect; false on any other URL
await auth.restore(); // on load: one refresh when this browser signed in before
const accessToken = await auth.getAccessToken(); // send as `Authorization: Bearer`
```

| Call                            | Request                                                                                                                    | What the client does                                                                                                                                                                                                                                                                             |
| ------------------------------- | -------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `handleCallback()`              | `POST /auth/session/exchange` with `{ code, codeVerifier, redirectUri }`, and `returnKey` after a sign-in from a held page | Checks state and issuer, strips the callback parameters, stores the token in memory and the account hint. Repeated calls share one promise.                                                                                                                                                      |
| `getAccessToken()`, `restore()` | `POST /auth/session/refresh`                                                                                               | Returns the memory token until `expiresAt - min(refreshLeewaySeconds, lifetime / 2)`, then refreshes. `{ forceRefresh: true }` refreshes now, for example after an API 401.                                                                                                                      |
| `logout(options?)`              | `POST /auth/session/logout`                                                                                                | Ends the backend session, then signs out every tab, marks the next `login()` as `prompt=login` and navigates to the `endSessionUrl` the backend returns (http or https only). `{ endIdpSession: false }` skips that navigation. Resolves `false` on `204`, unless `endIdpSession` is `'always'`. |

After a default `logout()` that resolves `true` the page is leaving for the IdP, so do not call
`login()` or navigate. To switch accounts, call `logout({ endIdpSession: false })` and then
`login()`; the forced `prompt=login` keeps the IdP from signing the old user back in.

`logout()` waits as long as `Retry-After` says and repeats a 429 or 5xx twice. When the header is
missing or hidden by CORS it waits one second, and it does not wait for more than five. A network
error is not repeated. One attempt lasts 20 seconds at most. `logout()` settles within 45, which includes the
wait for another tab that refreshes or signs out, but not your `onSignedOut`. Show that the sign-out is
running and disable the button. A second call during a running logout gets the result of the
first, and only the first `onSignedOut` runs. When the backend session did not end, `logout()` rejects with
`logout_failed` and the account stays signed in, in every tab and after a reload. Show that, and let
the person press sign out again. A later `logout()` asks the backend again. Close the account's local data
in `onSignedOut`, never before `logout()`:

```ts
await auth.logout({ onSignedOut: () => localData.clear() });
```

When somebody signs in before the logout is done, also between two attempts, `logout()` resolves
`false` and the new session stays. `onSignedOut` does not run. For another account the listeners already
got `account_changed`. The same person can also sign in again after another tab ended the old session.

When another tab only calls `clearSession()` during the logout, the backend session can go on. The tabs then
have no token and no account hint, but `logout()` still rejects with `logout_failed` until the backend
confirms the end. It resolves without its own answer only when another tab got that confirmation, by a
logout or by a rejected refresh.

`ClerkWebClient` and `WorkOsWebClient` follow the same rule. They wait 10 seconds for the SDK to load
and 10 for its sign-out. Without an answer from Clerk, `logout()` rejects and the account stays signed
in. When another account signs in during the sign-out, `logout()` resolves `false`, and a `logout()` of the
new account runs on its own, also while the `onSignedOut` of the old one still runs. AuthKit forgets its session before it asks WorkOS and does not report a failed request, so there
the account is signed out on this device while the session at WorkOS can go on. `clearSession()` ends only the local state and leaves the
backend session open, except after an [account deletion](#after-an-account-deletion).

Session calls are the only calls with `credentials: 'include'`. Each sends `X-Baukit-Session: 1`
(`BROWSER_SESSION_HEADER`) and `cache: 'no-store'`. API calls should keep the default
`same-origin` credentials and send the bearer token.

### Routers that read the address early

Expo Router reads the address when it loads and writes it into the history again after the app has mounted. Then
`code` and `state` come back after `handleCallback()` removed them. Create the environment of the client
before the router loads. It cleans the address at once and keeps the answer in memory until `handleCallback()`:

```ts
const environment = routedSessionEnvironment(config.redirectUri);
// load the router, then
const auth = new BrowserSessionClient(config, environment);
```

Give the client the same `redirectUri`. An address that is not the redirect URI stays as it is.

With WorkOS, create the `WorkOsWebClient` before the router loads and call its `takeCallback()`. It starts the sign-in
and cleans the address, also after a refused sign-in. `handleCallback()` waits for the same sign-in.

When the person declines or WorkOS refuses the sign-in, `handleCallback()` rejects with `authorization_failed` and the
`reason` `access_denied` or `other`, as `BrowserSessionClient` does, and removes the answer from the address. It never
passes on the `error_description`. It reports only an answer to a sign-in that this tab started, and only one. AuthKit
sends no `state` that the client could compare, so while a sign-in of this tab is open, a foreign link with an `error`
looks the same. `logout({ thenLogin: {} })` opens the sign-in page of WorkOS again, also when nobody was signed in.

When WorkOS does not finish a sign-in, `handleCallback()` rejects with `token_exchange_failed`. AuthKit does not tell
whether WorkOS refused the code or could not be reached, so ask for a new sign-in in both cases. An account from before
stays signed in, and `accessToken()` restores it. A code that this tab did not ask for is ignored.

### A sign-in that another tab finishes

With e-mail confirmation the link in the mail opens a new tab, and the provider finishes the sign-in there. Neither
tab can use the answer it gets, so the client handles both cases:

- The new tab has a code but started no sign-in. The client drops the code, because any foreign link can look like
  that, and `handleCallback()` resolves `false`. Restore the session as on every load. Without one, show the sign-in
  page and do not call `login()` on your own. When the person presses the button, the provider asks for no second
  password.
- The first tab gets `temporarily_unavailable` with `authentication_expired`. The client starts the same sign-in once
  more, with the same options, and the provider answers without a form. `handleCallback()` settles when the page left or
  after 10 seconds, so keep the return target until it does.

A deliberate sign-out still counts. The new request then sends `max_age`, so the provider accepts only a password that the person
entered since. A person with an older session at the provider who opens the registration form is not signed in with
that account. `handleCallback()` rejects with `authorization_failed` and the `reason` `already_signed_in`. It does the
same when the provider refuses twice in one tab. Offer to go on with a plain `login()`, or to sign out first.

### Create account asks first

With e-mail confirmation Keycloak cannot create an account for a person who is already signed in there: the link in
the mail ends at an error page. `login({ entry: 'register' })` therefore first asks the provider with `prompt=none`
whether the browser is signed in. The provider answers without a page. `login()` for a plain sign-in, `restore()` and
the registration form after a sign-out never send that question.

- Nobody is signed in. The provider sends the page back with `login_required`, and `handleCallback()` opens the
  registration form with `prompt=create`. The form replaces that page in the history, so Back leads to the page
  with the button.
- The browser is signed in. `handleCallback()` rejects with `authorization_failed` and the `reason`
  `already_signed_in`. The client drops the code and signs nobody in.
- Any other answer. `handleCallback()` rejects with `access_denied` or `other`, and opens nothing.

The person sees your app for a moment between the question and the form. `opensRegistration()` is true then. Read it
before `handleCallback()`, like `hasCallback()`, and show "Opening registration" instead of "Finishing sign-in" until
the call settles. It settles 10 seconds after it asked the browser to leave, also when the browser stayed, so the
button comes back. A reload before the form is there starts nothing.

### Sign out when only the provider knows the person

`already_signed_in` can mean that the provider has a session and the backend has none. A plain `logout()` changes
nothing then. This call opens the sign-out page of the provider and afterwards its registration form:

```ts
await auth.logout({ endIdpSession: 'always', thenLogin: { entry: 'register' } });
```

The provider asks for a confirmation, because no ID token names the session. It sends the page back to
`postLogoutRedirectUri`, by default the `redirectUri`, which must be a valid post-logout redirect URI of the client. `hasCallback()` is true
there and `handleCallback()` starts the next sign-in. `opensRegistration()` is true too when that is the registration
form. The page then carries a random `state` that the client keeps in
`sessionStorage[<storageKeyPrefix>:login-after-sign-out]`. Another `state` starts nothing.

### A page with a one-time code

An address such as `/invite/<code>` must not wait in `sessionStorage` while the person signs in. Pass it as
`returnRoute`, and take it back after the sign-in:

```ts
const parseHeldPage = createHeldRouteGuard(ROUTES, { storage: ROUTE_STORAGE }); // @baukit/navigation

await auth.login({ returnRoute: parseHeldPage(currentPage())?.route ?? null });

// on the next page load
if (await auth.handleCallback()) {
  const page = parseHeldPage(auth.takeReturnRoute());
  if (page !== null) {
    holdParams(page);
    history.replaceState(null, '', page.opensAt);
  }
}
```

`login()` makes a random key and sends it with the route to `POST /auth/session/return`. The backend answers with an
encrypted HttpOnly cookie and stores nothing. The tab stores only the key, sends it with the exchange, and gets the
route in the answer. `takeReturnRoute()` returns it once.

- **`null`.** The person signs in from another page. The client forgets the key of an earlier sign-in.
- **Left out.** The person signs in from the start page. A page whose sign-in stopped before, for example with Cancel at
  the provider, still opens after this one.

The sign-in waits 2 seconds at most for that request. When it fails, takes longer or meets a backend without the route,
the sign-in goes on and the start page opens. With two tabs the page of the last press opens, and the other tab gets
the start page. Check the route with `createHeldRouteGuard`, and redeem the code only after a press. `ClerkWebClient`
and `WorkOsWebClient` have neither `returnRoute` nor `takeReturnRoute()`.

### What lives where

- The access token, its expiry and subject live in the client object. Reload means one refresh.
- `localStorage[<storageKeyPrefix>:account]` holds `{ subject, signedInAt }` and nothing else.
  `account()` reads it, so an offline reload can open the right local profile. `hasSession()` is
  true while a token is in memory or the hint exists.
- `localStorage[<storageKeyPrefix>:token-account]` names the last token for `erased` in
  [After an account deletion](#after-an-account-deletion): issuer, subject, issue time, the last 16 characters of
  the signature and of `sid`. No server accepts it. It goes with the account hint.
- `localStorage[<storageKeyPrefix>:erased]` names the account of the last `profile_erased` until a page
  stayed open for 30 seconds after it. `onOtherProfileErased` tells it at the next start when the page closed earlier.
- `localStorage[<storageKeyPrefix>:session-generation]` counts the sessions that any tab got or ended, and
  `localStorage[<storageKeyPrefix>:session-ended]` holds the count at which the backend last ended one.
  `localStorage[<storageKeyPrefix>:session-sign-in]` holds the count at which the last sign-in began.
  `localStorage[<storageKeyPrefix>:session-cleared]` marks that this version signed the account out. None of them
  names an account.
- `sessionStorage[<storageKeyPrefix>:unfinished-sign-in]` is set from the callback until the backend answered it.
  It is a flag without the code or the verifier.
- `sessionStorage[<storageKeyPrefix>:transaction]` holds the PKCE `state` and `verifier`, the start time and
  the options of `login()` until the callback.
- `sessionStorage[<storageKeyPrefix>:return-key]` holds the random key of a page that the backend keeps, see
  [A page with a one-time code](#a-page-with-a-one-time-code). It never holds the page. The next session, sign-out or
  sign-in from another page removes it.
- `sessionStorage[<storageKeyPrefix>:sign-in-repeated]` and
  `sessionStorage[<storageKeyPrefix>:sign-in-answered-elsewhere]` are flags for the case in
  [A sign-in that another tab finishes](#a-sign-in-that-another-tab-finishes). The next sign-in or sign-out in the tab removes them.
- `localStorage[<storageKeyPrefix>:force-login]` holds the time of the last `logout()` or
  `clearSession({ reason: 'profile_erased', erased })`, so the next `login()` sends `prompt=login`. A successful exchange removes it.

Nothing token-shaped goes to localStorage, sessionStorage, IndexedDB or the Cache API, and the
package never reads a `<prefix>:tokens` key.

### Tabs

A refresh runs under the Web Lock `<storageKeyPrefix>:refresh`. The winner posts
`{ accessToken, expiresAt, subject }` on `BroadcastChannel('<storageKeyPrefix>:session')`; a tab
that was waiting for the lock takes that token instead of refreshing. Sign-out, expiry and
`clearSession()` are broadcast too, and other tabs drop their token and emit
`onSessionExpired`. Without Web Locks each tab refreshes on its own and the backend's 10-second
grace window answers the loser. Call `dispose()` to close the channel.

Each message carries the number of the sign-in it belongs to, and a message about an earlier sign-in never
changes the session of a tab. When it names an erased profile, `onOtherProfileErased` tells it, so the tab can
delete the data of that profile. A tab of a version before 0.51.4 sends no number. When its message
would end or replace this session, the client refreshes at once and lets the backend decide: a 401 ends the
session, any other failure keeps it until the next refresh. A refresh never brings back a session that another tab ended meanwhile. When the account hint is gone
after the answer, the tab waits up to 2 seconds for the message of the other tab, so it learns about
`profile_erased`, and otherwise reports `signed_out`. Without Web Locks one case stays open. When a tab clears the
session and signs in again while another tab still refreshes the old one, the later answer sets the cookie.

`logout()` and the code exchange of `handleCallback()` take the same lock. An answer of the backend can set
or delete the one session cookie of the browser, so a late answer to an old request would replace the cookie
of a new sign-in. A sign-in therefore waits for a running refresh or logout, for 45 seconds at most, and then
goes on without the lock. That limit matters when the browser froze the tab that holds it. The exchange
itself lasts 20 seconds at most and then rejects with `token_exchange_failed`. Without Web Locks a sign-in
does not wait. A tab that still runs a version before 0.51.4 does not take the lock for its logout, so
there the late answer stays possible until that tab reloads.

A tab that closes, navigates away or aborts its request gives the lock back before the answer is there. The
browser then closes the connection and drops the answer. Measured with Playwright 1.66 on Linux: a sign-in in a
second tab took the lock, and the answer to the first tab came 0, 5 or 300 ms later, from the same and from another
origin. Chromium 160 kept the new cookie in 60 of 60 rounds of each case, WebKit 27.2 in 40 of 40. Without the
lock and with both tabs open, a late answer replaced the new cookie, except in WebKit at 0 ms.

One limit stays when a sign-in runs without the lock, so without Web Locks (a page on plain `http`) or after the
45 seconds. The late answer to a refresh that succeeded sets the cookie of the old session again, and the
next refresh signs the person out. The backend cannot take that answer back. A refused refresh does not touch the
cookie. The dead cookie stays in the browser until the next sign-in, `logout()` or account deletion or until it expires, and
the client sends no refresh with it, because the account hint is gone.

The wait and the exchange can last 65 seconds together. Read `hasCallback()` before `handleCallback()` and show that
the sign-in finishes. The client drops the code when it takes the callback, so a reload during the wait cannot go
on with it. The next `handleCallback()` rejects once with `token_exchange_failed`, and the account from before stays
signed in. `clearSession()` in the same tab stops the waiting sign-in, and `handleCallback()` resolves `false`.

The tabs keep the account hint and three counters in `localStorage`. Product code that clears `localStorage` signs
each tab out at its next refresh with the reason `signed_out`, while the backend session stays. Use `logout()` to end
the session and `clearSession()` to drop only the local state.

When another tab signs in as another account, this tab takes the new token and emits
`onSessionExpired` with the reason `account_changed`. The old account's session is over here and the
new one is active. Close the old account's data and load the profile again. Don't treat it as a sign-out.
A `getAccessToken()` call that began under the old account resolves `undefined`, so its request never
carries the new account's token. That also holds when this tab knew the old account only from the hint
another tab stored. A refresh for the same account emits nothing. This tab's own
sign-in emits nothing either, because `handleCallback()` resolves `true`.

A 401 can still arrive for a request that used the old token. Give `@baukit/api-runtime` a
`sessionSubject` and clear it in the listener. The runtime then asks for the current token, runs no
hook for that request and gives the caller `account_changed`. Without it, the
runtime refreshes the new session and repeats the old request with the new account's token.

### After an account deletion

The backend deletes the sessions of an erased account together with its data, but the answer to the deletion
cannot delete the cookie. API calls carry no credentials, so the browser ignores a `Set-Cookie` from another
origin. `clearSession({ reason: 'profile_erased' })` of `BrowserSessionClient` therefore calls `POST
/auth/session/logout`, which deletes the cookie also when the session is already gone. Call it only when the
deletion went through.

The local sign-out does not wait for that request, and a failure is not reported. The request waits for a
running refresh and repeats a 429 or 5xx twice. It is not sent when somebody signed in meanwhile, so the
cookie of the new session stays. When the page closes first or the backend cannot be reached, the cookie
stays until the next sign-in or until it expires. It opens no session.

A browser that did not ask for the deletion, or that closed before the answer, learns of it at its next refresh.
The backend answers `401` with the code `profile_erased`. The client reports `profile_erased` with
`erased: { account }`, where `account` names the last token that this browser got, and
`useSessionPersistence` of `@baukit/data-contracts` deletes the data of that account. Without an account, for
example after an opaque token or when another tab signed in meanwhile, `erased` is empty and nothing is deleted.
The client stores the report before it removes the account. When the page closes before the app stored which data has to
go, `onOtherProfileErased` hears the same report at the next start, so connect it before the first render. A report that
comes twice deletes nothing more. A backend before 0.55.0 answers `session_expired`, which is a sign-out.

### Failures and offline

| Refresh outcome                               | Result                                                                                          |
| --------------------------------------------- | ----------------------------------------------------------------------------------------------- |
| `401` (`session_expired`)                     | Clears the token and account hint in every tab, emits `refresh_rejected`, resolves `undefined`. |
| `401` (`profile_erased`)                      | The same, but emits `profile_erased` with `erased` and deletes the cookie.                      |
| Network error, `429`, `5xx`                   | Rejects with `OidcError('refresh_failed', { retryable: true })`. The account hint stays.        |
| Any other status, such as `403 csrf_rejected` | Rejects with a non-retryable `refresh_failed`. The account hint stays.                          |

Only a 401 signs the browser out. Queue sync and API calls while `getAccessToken()` rejects with a
retryable error and open local data from the account hint.

`onSessionExpired()` (alias `subscribeSessionExpired()`) reports `refresh_rejected`,
`profile_erased`, `account_changed`, or `signed_out` when another tab logged out or cleared the session. This tab's
own `logout()` and plain `clearSession()` emit nothing. `clearSession({ reason: 'profile_erased', erased })`
requires `erased` with the profile and account of the refused request, and the event carries it. The client
can't add it to that call. When the call comes late, it knows only the person who is signed in by then, and their data would
go. Other tabs report `profile_erased` only when `erased` names a profile or an account. Without a name they
report `signed_out` and keep their local data, because a tab must not erase its own last profile for another one.
In `onProfileErased` of `@baukit/api-runtime`, pass
`erased: { profileId: context.subject, account: context.refusedAccount }`. After an account deletion in the
app, pass `erased: { profileId }`. `accessToken()` is an alias of
`getAccessToken()`, so the client fits the same provider contract as the Clerk and WorkOS
adapters.

An erasure in another tab can also arrive after the next account signed in. The session of this tab goes on
then, `onSessionExpired()` emits nothing, and `onOtherProfileErased()` names the profile. Hand it to the reports of
`@baukit/data-contracts`, which delete its data and leave the open profile alone:

```ts
const otherErasures = new ErasedProfileReports();
auth.onOtherProfileErased(otherErasures.report);
useSessionPersistence(lifecycle, { ...session, client: auth, otherErasures });
```

To change one part of the browser environment, spread the default one:
`new BrowserSessionClient(config, { ...browserSessionEnvironment(), fetch: trackedFetch })`.

Display `safeAuthErrorMessage(error)` at the UI boundary. It returns only library-owned
allowlisted messages and never provider descriptions, response bodies, authorization codes, or
token content.

### Report failures that a retry does not cure

The clients try again after a failed load or refresh, and their errors do not say what went wrong inside.
`subscribeFailure` of `BrowserSessionClient`, `OidcClient`, `ClerkWebClient` and `WorkOsWebClient` tells about
the failures that a retry will probably not cure, such as a wrong issuer or an answer of the wrong shape. Send
them to your error reporter:

```ts
auth.subscribeFailure((failure) => {
  void telemetry.captureError(failure, { componentName: 'SignIn' });
});
```

Each distinct failure arrives once. A missing network, a time limit, a 408, 425, 429 or 5xx, an HTML page or an
empty answer with the status 200 and the end of a session are never told. The name says what happened, such as
`OidcError discovery_failed 404` or `ClerkError api_response_error 400 host_invalid`. The error also holds stack
frames without the query of an address, but not the message of the provider. Subscribe before the first call,
because an earlier failure is told only when it happens again.

- `not_json` at the end, as in `OidcError refresh_failed 403 not_json`, means that the 4xx came with an HTML page
  or without a body. A proxy, a firewall or a wrong path answers like that, not the backend or the provider.
- `OidcError token_exchange_failed 400` means that the backend or the provider refused the code. A single report is
  mostly a code that got too old. Many of them point to a redirect URI that the backend does not allow.
- `OidcError refresh_failed 401` and `OidcError logout_failed 401` mean that the 401 has neither the code
  `session_expired` nor `profile_erased`, so something in front of the session routes sent it. A refresh still
  signs the browser out.

The vendor SDKs hide some failures, and these are not told:

- AuthKit ends the session on every refused refresh that is not a 408, 429, 500, 502, 503 or 504, also on the 403
  of a firewall. It passes on neither the status nor the answer, so `WorkOsWebClient` signs out with
  `refresh_rejected` as if WorkOS had refused the session. It does not say either why it could not redeem a code.
- Clerk's SDK hides why its first load failed, unless Clerk itself refused it with a 4xx. The client gets the reason
  at its next attempt, and tells about it then. When the browser still has Clerk's session cookie, the SDK goes on with it and
  there is no next attempt. An HTML page in place of Clerk's answer is never told, because the SDK leaves out
  its status.

### `OidcClient`

`OidcClient` is the redirect half on its own: `discover()`, `login()`, `hasCallback()`, `opensRegistration()`,
`completeCallback()` (returns `{ code, codeVerifier, redirectUri }` or `undefined`, with `returnKey` when `login()` got one), `continueLogin()`, `requireFreshLogin()`,
`confirmFreshLogin()` and `clearTransaction()`. It never redeems a code and holds no token. The
issuer is normalized and resolved only through `/.well-known/openid-configuration`. Pass a unique
`storageKeyPrefix` when more than one client for the same issuer and client ID shares an origin.
`offlineAccess` (default `false`) adds `offline_access`; `openid` is always included.

### Language of the sign-in page

`locale` is a function that returns the language the app shows, such as `de` or `de-AT`. `BrowserSessionClient` and
`OidcClient` call it at each sign-in and send the answer as
[`ui_locales`](https://openid.net/specs/openid-connect-core-1_0.html#AuthRequest). Separate several languages with
spaces, the preferred one first. When the function throws or returns anything but language tags, the sign-in opens
without the parameter.

```ts
new BrowserSessionClient({ ...config, locale: () => currentLanguage() });
```

Keycloak follows it when the realm has `internationalizationEnabled` and lists the language in `supportedLocales`. It
skips a language it does not have. `ClerkWebClient` and `WorkOsWebClient` have no such option: neither provider
documents a parameter for the language of its hosted page.

## Boundaries

The package handles the browser side of the OIDC authorization-code flow. It renders no UI,
depends on no framework or router, and makes no authorization decision: what a signed-in user is
allowed to do is the product's question, and the server's. The refresh token never reaches the
browser; the product backend holds it.

`@baukit/auth-native` is the same contract for React Native and Expo.

## Provider adapters

`@baukit/auth-web/clerk` exports `ClerkWebClient`, using the optional
`@clerk/clerk-js` peer. Supply a publishable key and redirect URI. An optional
JWT template can add a REST audience. The adapter uses Clerk's hosted sign-in,
refresh and sign-out without exposing its SDK to product components. Errors of Clerk become an
`OidcError`. Without an answer within 15 seconds, `handleCallback()` and `accessToken()` reject with a
retryable `refresh_failed` and `login()` with a retryable `authorization_failed`. The account stays.
The same holds when Clerk's SDK starts without an answer and reports an empty client. The next call asks
Clerk again and goes on with the session it names, or signs out when it names none.
When Clerk's own error body says that the session is over, `accessToken()` resolves `undefined` and
emits `refresh_rejected`. A bare 401 is not enough, because a proxy can send one.

`@baukit/auth-web/workos` exports `WorkOsWebClient`, using the optional
`@workos-inc/authkit-js` peer. Supply the public AuthKit client ID and redirect
URI. Network refresh failures retain the session; terminal rejection emits the
same session-expired event as `BrowserSessionClient`. Both adapters implement `hasSession`,
`account`, `handleCallback`, `login`, `accessToken`, `clearSession`, `logout`,
`subscribeSessionExpired` and `subscribeFailure`.

`account()` names the account that signed in last in this browser and was not signed out. The adapters
keep `{ subject, signedInAt }` without a token in `localStorage[baukit-clerk:<publishableKey>:account]` and
`localStorage[baukit-workos:<clientId>:account]`, where `subject` is the user ID of Clerk or WorkOS. A
sign-out, a refused session and an erased profile remove it. When `handleCallback()` rejects with a retryable
error and `account()` names someone, the provider could not be reached. Offer a retry instead of the
sign-in, and call `accessToken()` or `handleCallback()` again. `hasSession()` is `true` for this
account until the provider refuses it.

A sign-in in another tab can move the SDK session of this tab to another user. Both adapters then emit
`account_changed` in the same tick, and an `accessToken()` call that began under the old user resolves
`undefined`. Clerk's SDK learns of the change when it reads its client again, for example when the
window gets the focus, so not while Clerk cannot be reached. `WorkOsWebClient` reads the account that the
other tab saved in `localStorage`, at once and without an answer of WorkOS. Until WorkOS confirms the new
user, `accessToken()` rejects with a retryable `refresh_failed` and `logout()` with `logout_failed`. `ClerkWebClient` emits
`signed_out` when its SDK reports that nobody is signed in any more. A test that mocks `Clerk` needs its
`addListener` method and its `loaded` property.

Clerk and browser WorkOS emit `profile_erased` and block local token access, but
do not persist a force-login marker or force fresh provider authentication. Their
SDK adapters do not expose that control through the current sign-in contract.
Configure a JWT template with `auth_time` for re-onboarding and require fresh
authentication in the provider integration before admitting an erased subject.

## Login options

`login()` takes an optional `{ stateDecoration, entry, freshLogin }`. `appearanceStateDecoration({ mode, primaryColor, secondaryColor })` returns the state segments the `baukit-accessible` Keycloak theme reads (`ap1.<d|l|s>[.PRIMARY.SECONDARY]`). Segments must match `[A-Za-z0-9]+` and colors must be `#RRGGBB`, otherwise `login()` throws. `entry: 'register'` asks with `prompt=none` whether the browser is signed in and then sends `prompt=create`, see [Create account asks first](#create-account-asks-first). `freshLogin: true` sends `prompt=login`, so the provider asks a signed-in person for the password again. Use it when the API refuses an action with `recent_sign_in_required`. The session and its local data stay until the new sign-in finishes. No other authorization parameter can be set by the caller. The browser builds the authorization URL, so the `/auth/session` backend routes never see these options. They only redeem the code, and the callback rejects a state that differs from the stored one.

An app with its own web client passes the mode it shows (`light`, `dark` or `system`) at every sign-in, also while nobody is signed in:

```ts
await client.login({ stateDecoration: appearanceStateDecoration({ mode }) });
```

Without it the theme follows the device, so an app in dark mode opens a light sign-in page on a device set to light. `OidcClient` and `BrowserSessionClient` take the option. `ClerkWebClient` and `WorkOsWebClient` do not.
