# `@baukit/auth-native`

Provider-neutral native OIDC authorization-code client with S256 PKCE, standard discovery, secure-storage and browser-flow ports, refresh rotation, and local-first sign-out. The core has no React, router, or product UI dependency.

```ts
import { createExpoOidcClient } from '@baukit/auth-native/expo';
import * as AuthSession from 'expo-auth-session';

const auth = createExpoOidcClient({
  issuer: 'https://identity.example.com/tenant',
  clientId: 'product-mobile',
  redirectUri: AuthSession.makeRedirectUri({ scheme: 'product', path: 'oauth' }),
  offlineAccess: true,
});

await auth.initialize();
const result = await auth.signIn();
if (result.status === 'cancelled') {
  // Restore focus or announce cancellation. This is not an authentication error.
}
```

The issuer is resolved only through `/.well-known/openid-configuration`; provider-specific paths are never manufactured. A successful authorization-code exchange is followed by an authenticated UserInfo request. Its non-empty `sub` is the authoritative subject stored in the immutable session. The package does not trust an unverified, locally decoded ID-token claim as identity.

`session()` exposes the subject, access token, optional refresh and ID tokens, and the `issuedAt` and `expiresAt` timestamps in epoch milliseconds. Refresh responses retain the previous refresh token or ID token when the provider omits either. When a session inside the configured refresh window has no refresh token, `accessToken()` clears it and returns `undefined`; callers should present sign-in again.

`refreshOnRestore` makes `initialize()` refresh an expired stored session before it resolves. A rejected refresh ends the session and a network error keeps it. It defaults to false, and `createWorkOsNativeClient` sets it to true.

`refreshLeewaySeconds` defaults to 30 seconds; the refresh window is the smaller of that value and half the token lifetime, measured as `expiresAt - issuedAt`.

`offlineAccess` deliberately defaults to `false`; set it to `true` only when the provider is configured to issue refresh tokens for `offline_access`. `accessToken()` shares one refresh across concurrent callers. Pass `{ forceRefresh: true }` after a 401 to bypass the proactive expiry window while still joining any refresh already in flight. Callers share a refresh only within one session: a sign-in, a sign-out or `clearSession()` ends the sharing. A call whose session ended before its refresh did resolves to `undefined`, never to the token of the session that followed.

Terminal refresh rejection (`invalid_grant`, `invalid_token`, or HTTP 400/401) clears the session and resolves to `undefined`. Subscribe with `subscribeSessionExpired()` to stop schedulers and move UI to signed-out state. Network, malformed-response, rate-limit, and provider 5xx failures preserve the stored session and reject with a sanitized `OidcError` whose `retryable` property is `true`. While the access token has not reached `expiresAt`, a plain `accessToken()` call returns it instead of rejecting; `{ forceRefresh: true }` still rejects.

`locale` is a function that returns the language the app shows, such as `de` or `de-AT`. The client calls it at each sign-in and sends the answer as [`ui_locales`](https://openid.net/specs/openid-connect-core-1_0.html#AuthRequest). Separate several languages with spaces, the preferred one first. When the function throws or returns anything but language tags, the sign-in opens without the parameter. Keycloak follows it when the realm has `internationalizationEnabled` and lists the language in `supportedLocales`. The Clerk and WorkOS clients send no language, because neither provider documents a parameter for it. A `BrowserFlowPort` of your own gets the value as `uiLocales` of the request and sends it as `ui_locales`.

`scheduleTokenRenewal({ issuedAt, expiresAt, renew })` runs `renew` 30 s before `expiresAt`, or halfway through the lifetime of a token that lives less than a minute. It waits at least 10 s from `issuedAt`, and without `issuedAt` 10 s from the call. A wrong device clock, or one that changes while the app is open, does not renew in a loop. A failed attempt retries with full-jitter exponential backoff (1 s ceiling, doubled per retry, capped at 60 s) and stops only on a terminal refresh rejection. It returns a cancel function; call it when the session changes or ends.

```ts
const cancel = scheduleTokenRenewal({
  issuedAt: session.issuedAt,
  expiresAt: session.expiresAt,
  renew: () => auth.accessToken({ forceRefresh: true }),
  onError: (cause) => setError(safeAuthErrorMessage(cause)),
});
```

`subscribeSessionExpired()` reports `refresh_rejected`, `refresh_unavailable`, or `profile_erased`. On a backend 401 with code `profile_erased`, call `clearSession({ reason: 'profile_erased', erased })` with `erased: { profileId: context.subject, account: context.refusedAccount }` from `onProfileErased`. It clears the local session and emits the reason once per call, and the event carries `erased` to the code that erases local data. Take `erased` from the refused request, or from the profile you deleted. The client can't add it. When the call comes late, it knows only the person who is signed in by then, and their data would go. By the time a listener runs, `session()` is already `undefined`. The listener runs before the saved session is deleted, and it runs also when that deletion fails. Plain `clearSession()` emits nothing. OIDC persists a force-login marker under `storageKeyPrefix`, so the next `signIn()` requests `prompt=login` even after a reload. A failed or cancelled login keeps the marker; a successful sign-in removes it. Fresh authentication gives the provider a new `auth_time` for profile re-onboarding.

`subscribeAccountState(client, listener)` joins `session()`, `subscribe()` and `subscribeSessionExpired()` of any sign-in client. The listener gets the whole `AccountState` at once and after every change: `{ session }`, `{ ended }` with the expiry event, or `{}`. A state never holds both, so an app that stores it cannot show "session expired" beside a session. The end stays until the next session. Clear it in the app when a sign-in starts.

```ts
const unsubscribe = subscribeAccountState(auth, setAccount);
```

`signOut()` deletes the local session before provider interaction. When secure storage fails, it rejects and the account stays signed in, because the stored refresh token would sign it in again after a restart. An account that signed in meanwhile stays instead. It then attempts the discovered end-session endpoint. A missing, cancelled, or failing provider logout persists a fail-safe flag so the next `signIn()` includes `prompt=login`; that flag is removed only after provider logout or a later successful sign-in. Corrupt secure-storage state, including sessions without `issuedAt`, is deleted and treated as signed out.

Use `safeAuthErrorMessage(error)` at UI boundaries. Errors contain only allowlisted library codes/messages and optional HTTP status numbers. Provider bodies, authorization codes, tokens, and adapter exception messages are never copied into errors or logs.

The default Expo entry point uses `expo-auth-session`, `expo-linking`, `expo-secure-store`, `expo-web-browser` and `react-native`, which are peer dependencies. For deterministic tests or another native stack, construct `NativeOidcClient` with your own `SecureStoragePort`, `BrowserFlowPort`, `fetch`, and clock.

On Android the sign-in page opens in the task of the app, and Android can end the app while the page is open. The provider's answer then starts a new process. Its `initialize()` finishes the sign-in: it reads the answer from the link that started the app and redeems the code. For that, `signIn()` puts the state and the PKCE verifier into the secure store before the page opens, under `<storageKeyPrefix>.pending-sign-in`.

- The entry counts for ten minutes. The client deletes it when the page answers, when the person cancels, when the page cannot open, and with every end of a session.
- The new process deletes the entry before it sends the code, so an answer works once. When it cannot delete the entry, it sends nothing.
- A link with another state is no answer. The client ignores it and keeps the entry, so another app that opens the scheme can neither sign in its own account nor stop the sign-in.
- When an account is signed in at the start, the client deletes the entry and keeps the account.
- `initialize()` rejects with an `OidcError` when the provider refuses, the answer is too late or the exchange fails. The next call resolves without a session. Show the error on the sign-in screen.

iOS gives the answer only to the process that opened the page, so nothing is stored there. A user who returns to the app through its launcher icon closes the page and starts the sign-in again. Through the recent apps the page stays open. The client does not finish a sign-in whose answer reaches a new process that was already running, for example one that a push message started.

A `BrowserFlowPort` of your own that calls `openAuthSessionAsync` or `promptAsync` needs `createTask: false` for this. To finish an interrupted sign-in it must also await `request.beforeOpen({ state, codeVerifier })` before the page opens, and the environment needs `startLink`, which returns the last link that opened the app.

`signIn({ entry: 'register' })` opens the registration form at once, also when the browser of the sign-in page still has
a session at the provider. If Keycloak then asks that person to confirm an e-mail address, the link in the mail ends at an
error page, and they must sign out at Keycloak first. `@baukit/auth-web` avoids this with a question in front of the form.
The native client does not ask, because the browser sheet closes on every answer: it would open and close once before the
form, and iOS could ask for permission each time. This limit comes from reading the code. Nobody tested it on a device.

`signIn({ freshLogin: true })` sends `prompt=login`, so the provider asks a signed-in person for the password again. Use
it when the API refuses an action with `recent_sign_in_required`. The session stays when the person cancels.

Session and force-login keys use dot separators. The default prefix encodes the
issuer and client ID with SecureStore-safe characters. A custom `storageKeyPrefix`
must be non-empty and contain only ASCII letters, digits, `.`, `-` and `_`.
Construction rejects invalid prefixes before accessing storage. No key rewrite
adapter is needed. Old keys are not migrated.

Universal Expo products can pass a `storage` port to
`createExpoOidcEnvironment` or `createExpoOidcClient`. This supports a web
localStorage adapter or a product-owned compatibility/migration wrapper while
retaining the standard Expo browser flow.

## Themed login pages

A login theme can match the app's appearance when the app tells it the theme
through the OAuth `state`. Pass the segments to `signIn` and give the Expo flow
an entropy source:

```ts
import { appearanceStateDecoration } from '@baukit/auth-native';
import { createExpoOidcClient } from '@baukit/auth-native/expo';
import * as Crypto from 'expo-crypto';

const auth = createExpoOidcClient(config, {
  randomBytes: (size) => Crypto.getRandomBytesAsync(size),
});

await auth.signIn({ stateDecoration: appearanceStateDecoration({ mode: 'dark' }) });
```

The state becomes `ap1.d.<64 hex characters>`, or
`ap1.d.<PRIMARY>.<SECONDARY>.<nonce>` when you pass both `#RRGGBB` colors.
`decoratedAuthorizationState` needs at least 32 random bytes and accepts only
ASCII letters and digits per segment. The nonce keeps the state unguessable, and
the client still compares the returned state with the one it sent.

Decoration never blocks sign-in. Without `randomBytes`, or when the entropy
source throws or a segment is malformed, the flow uses AuthSession's own state
and the login page shows its default theme. `createExpoBrowserFlow` is the same
flow on its own, for products that build their `NativeOidcEnvironment` by hand.
Other `BrowserFlowPort` implementations may ignore `stateDecoration`.

The state travels in the authorization URL, so the provider and its access logs
see it. Put appearance hints there, never user data. The Keycloak theme from the
`baukit` CLI's OIDC template decodes the `ap1` format.

## One session per account

`accessToken()` returns the token of whoever is signed in. Work that started for one account and finishes after another signed in would use the wrong token. `@baukit/auth-native/account` binds the work to its account. The subpath has no Expo import.

```ts
import {
  AccountAnalytics,
  createAccountSession,
  PushRegistration,
  storedInstallSecret,
} from '@baukit/auth-native/account';

const push = new PushRegistration({
  source,
  tokens,
  installSecret: storedInstallSecret(secureStorage, 'push-secret', randomUUID),
});
const analytics = new AccountAnalytics(loadAnalyticsClient);

// after sign-in
const account = createAccountSession(auth, session.subject);
await push.register(account, devicesApi(account));
await analytics.identify(account, profileId);

// on sign-out
await push.unregister(account, devicesApi(account));
await analytics.reset(account);
await account.signOut();
```

- `account.accessToken()` rejects with the code `account_changed` when the account is not signed in, also when that happens during a refresh. Check it with `isAccountChanged(error)`. Use it as the token source of the account's API runtime, so a profile deletion can't reach the next account.
- `account.signOut()` and `account.clearSession()` do nothing when another account is signed in. The same account can sign back in and use its old `AccountSession` again.
- Create one `PushRegistration` and one `AccountAnalytics` per app and pass the same `account` object to all calls of one sign-in. They run one call at a time. A registration that another account or a sign-out replaced is skipped, and a late `unregister` or `reset` of the old account does nothing.
- Call `unregister` before `signOut`, because the request needs the account's token. A failed request does not reject and keeps the stored token, so `signOff` can remove the device later.
- When a session ends and `unregister` failed or never ran, call `push.signOff(api)`. `api.signOff({ token, installSecret })` posts both values to the route of `push_sign_off_router` in the `baukit-push` crate, without an access token, and must reject when the request fails. Call it when the session expires and at each start that finds no session:

  ```ts
  auth.subscribeSessionExpired(() => void push.signOff(signOffApi));
  if ((await auth.initialize()) === undefined) await push.signOff(signOffApi);
  ```

  A failed request does not reject and keeps the stored token, so the next call tries again. The call does nothing while the account that registered last is signed in, and the next account registers only after it finished.

- The store's part is `PurchaseSession` in `@baukit/purchases-core`.

## Open local data without the server

`@baukit/auth-native/server-profile` keeps which profile the server confirmed last. It stores the profile ID and the auth subject, nothing else, and has no Expo or React import.

```ts
import {
  forgetConfirmation,
  ServerProfileConfirmation,
  ServerProfileSession,
} from '@baukit/auth-native/server-profile';

const confirmation = new ServerProfileConfirmation(secureStorage, 'my-app.confirmed-profile');
const profile = new ServerProfileSession({
  subject,
  read: (request) => currentUser(request), // hands `request` to fetch as options
  confirmation,
  subjectMismatch: () => new Error('The profile belongs to another account.'),
  onChange: ({ profileId, profile, error }) => render(profileId, profile, error),
});
profile.ask(bindApiToProfile);

// on sign-out, account switch, account deletion and an expired session
profile.stop();
forgetConfirmation(confirmation);
```

- `profileId` without `profile` comes from the device. It opens at once on a network failure, 429 or 5xx, and after 5 seconds without an answer. The session keeps asking.
- Its fields are unknown, not empty. Do not read a missing field as "no" and do not write it over cached data.
- A 401 or 403 erases the entry and reports the error without a `profileId`, also when it comes late. Close the local data then.
- Any other lasting error, such as a 404 or an answer that cannot be read, keeps an open profile open and reports the error with its `profileId`. The session stops asking until the next `ask`. Decide by `profileId` whether the local data stays open, not by `error`. Without an open profile the state has only the error.
- `ask(onConfirmed)` calls back before it reports the profile that the server confirmed. Call it again for each new token. The open profile stays open meanwhile. For a press on "Try again" call `ask(onConfirmed, { passNetworkHold: true })`. Its first read then goes out although network failures hold the API, and the reads by timer still wait.

## Boundaries

The package owns the native OIDC flow, session storage, and refresh. It ships no screens, no
navigation, and no authorization logic; what a signed-in user may do is decided by the product and
enforced by the server.

The core has no React, router, or product UI dependency, and the Expo entry point is a separate
subpath. Construct `NativeOidcClient` with your own `SecureStoragePort`, `BrowserFlowPort`, `fetch`,
and clock when you are on another native stack or want a deterministic test.

`@baukit/auth-web` is the same contract for browsers.

## Provider adapters

`@baukit/auth-native/clerk-expo` creates a `ClerkNativeClient` and its React
`Provider` together. Install the optional `@clerk/expo` and React peers, apply
Clerk's Expo config plugin, and render the returned provider once around the app.
Supply the publishable key and `SecureStoragePort`. The bridge uses Clerk's
hosted sign-in and token cache. `@baukit/auth-native/clerk` exports the client
and SDK port separately for other integrations.

The provider renders the app beside `ClerkProvider`, not below it, because it
mounts the SDK again after a start without network. Hooks of `@clerk/expo`
therefore have no context in the app. Use the client instead.

A person who was signed in starts without network. `initialize()` waits at most
5 seconds for Clerk and then returns the saved session. The secure storage holds
only the claims that tell accounts apart, never a usable token. `session()` of
such a start has a past `expiresAt`, and its `accessToken` is a copy that no
server accepts. Send only what `accessToken()` returns. It rejects with a
retryable `refresh_failed` until Clerk issued a token. The provider loads the
SDK again with growing waits of up to 30 seconds.

The saved session ends only when Clerk's own error body says that the session is
gone. A 401 or 403 of a firewall or of a network's login page changes nothing.

With a `ClerkProvider` of your own, `initialize()` has the same limit. For the
start without network do three more things:

- Pass `{ storage, storageKey }` to `new ClerkNativeClient(...)`.
- Call `bind()` only once Clerk answered. The SDK also reports `isLoaded` with
  an empty client of its own when only the request for the client failed, for
  example while the system says that the device is offline. A client that Clerk
  sent has an `id`. Without that check a bound client ends the saved session.
- Call `loadFailed(cause)` when the SDK reports the status `error` or its
  `load()` rejects, and call `load({ standardBrowser: false })` again. The SDK
  does not retry by itself. Once `loaded` is true, `load()` does nothing. Call
  `__internal_reloadInitialResources()` then, as `createClerkExpoClient` does.

`loadFailed` also tells `subscribeFailure` about a cause that is no network
failure. Use `reportFailure(cause)` for one that you handle yourself.

`@baukit/auth-native/workos` exports `createWorkOsNativeClient`. Supply the
AuthKit public client ID and the existing Expo browser/storage environment.
It runs S256 PKCE through the browser port and exchanges tokens using WorkOS's
JSON public-client API. It stores refresh tokens in secure storage and clears
them before ending the provider session. No API key belongs in the app.
Provider clients share `initialize`, `session`, `subscribe`, `accessToken`,
`signIn`, `signOut`, `clearSession`, `subscribeSessionExpired` and
`subscribeFailure` with OIDC.

The clients try again after a failed load or refresh. `subscribeFailure` tells
about the failures that a retry will probably not cure, such as a wrong issuer
or an answer of the wrong shape, also when they stop a sign-in. Send them to your error reporter:

```ts
client.subscribeFailure((failure) => {
  void telemetry.captureError(failure, { componentName: 'SignIn' });
});
```

Each distinct failure arrives once. A missing network, an outage of the provider,
a 408, 425 or 429, the 401 of a session that ended, a used code, an HTML page or an empty answer in place of
JSON and a sign-out are never told. The error holds
names, codes, a status and stack frames, not the message of the provider. Subscribe
before `initialize()`, because an earlier failure is told only when it happens
again.

Clerk keeps its session on its own servers and in the SDK's token cache, so
`signOut()` ends it there first. When Clerk cannot be reached, the result is
`{ providerLogout: 'failed' }` and `session()` still returns the account. Show
the failure and let the person try again. An account that signs in before Clerk
answers stays signed in, whatever the result says, so compare `session()` with
the account that signed out. `createAccountSession` guards only the start.

Native WorkOS uses `NativeOidcClient` and inherits the persisted `prompt=login`
request. Clerk emits `profile_erased` and clears the local session, but its SDK
bridge does not persist a force-login marker or force fresh authentication.
Clerk needs a JWT template with `auth_time` for re-onboarding and fresh provider
authentication before the backend can admit an erased subject.
