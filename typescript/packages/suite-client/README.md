# @baukit/suite-client

Headless suite linking for web and native clients. The package exports a typed
HTTP client, OAuth session handling, authorize and connected-app state, return URL
and native intent guards, peer opening, notices, and English, German and Spanish
messages. It imports no Expo module. React hooks are in `@baukit/suite-client/react`, and
only that subpath needs React.

## Client and session

Construct `SuiteClient` with the product's authenticated JSON transport. Prefix
paths with the product API base. Decode Baukit errors into an `Error` with a string
`code`, such as `ApiError` from `@baukit/api-runtime`. Successful replay and delete
requests have empty bodies.

`SuiteClient` belongs to one account. Its second argument says whether that account is still
signed in. The client asks before and after each request and fails with `unauthenticated` when
it is not. Between that check and the send, only the transport knows whose token it takes. So
the `fetch` of the transport must come from `@baukit/api-runtime` with `sessionSubject` set. It
rejects a request whose account changed while the token was read. Another `fetch` sends such a
request with the token of the new account.

The types demand this. `suiteFetchTransport` takes only a `fetch` with `accountBound: true`, which
`createApiRuntime` and `createApiFetch` return when you pass `sessionSubject`. A wrapper around that
`fetch` loses the mark. Add it again when the wrapper passes every call on to the same `fetch`:
`Object.assign(wrapper, { accountBound: api.fetch.accountBound })`. A `SuiteTransport` of your own
sets `accountBound: true` itself and then has to keep that promise.

Construct one `SuiteSession` per signed-in session and share it between the native
auth session and redirect handler. Supply `OAuthSessionCoordinator` storage, clock,
nonce, web redirect and native session adapters from `@baukit/integrations-client`.
Web adapters redirect the same tab. Native adapters open an auth session and pass
its result back. Persist OAuth state across a cold launch. The coordinator checks
the return endpoint, nonce and ten-minute expiry before completing the server request.

```ts
import { SuiteClient, ConnectedApps } from '@baukit/suite-client';

// Product adapters supply transport and the configured session instance.
const client = new SuiteClient(transport, () => currentSubject() === subject);
const connectedApps = new ConnectedApps(client, session);
await connectedApps.load();
const result = await connectedApps.connect('beta');
if ((result.type === 'ready' || result.type === 'failed') && result.completed) {
  if (navigation.claimSuiteConnectionAnnouncement(result.completed.requestId)) {
    announceConnected(result.completed.peerApp);
  }
}
```

A successful connection refreshes the lists. `connect()` returns
`completed: { peerApp, requestId }` on the `ready` state, or on the `failed` state
if that refresh fails. A failed state with `completed` means the server connected
the apps; its `code` describes the refresh error. Handle that error separately
from the connection announcement. A later `load()` clears `completed`.

Share one `SuiteNavigationStore` between this caller and `SuiteLinkedMachine`.
Its announcement guard deduplicates the native auth-session result and redirect
notice by request id. The session redeems the code once even if both paths fire.

## Runtime and storage

`createSuiteRuntime` builds the client, the session and the stores for one signed-in
account. The [suite guide](../../../docs/guide/suite-and-platform.md#the-client-side) has
one example for web and one for Expo.

- `transport` is your authenticated transport. Build it with `suiteFetchTransport({ fetch, basePath })`
  from the `fetch` of an `@baukit/api-runtime` runtime that has `sessionSubject`.
- `isCurrentIdentity` says whether the account of this runtime is still signed in. The
  runtime asks before and after each request and fails with `unauthenticated` when it is not.
- `storage` comes from `createSuiteOAuthStorage(port, { product, subject })`. The port has
  `get`, `set` and `delete`, so a `KeyValueStore` of `@baukit/data-contracts` and the
  `SecureStoragePort` of `@baukit/auth-native` both fit. The record holds the state nonce, the
  return URL without a code and the start time. It holds no token and no verifier. Each account has its
  own record. A record that is unreadable or older than ten minutes is deleted and reads as none.
  Pass the ID that your account deletion knows as `subject`, see
  [Delete the record of an erased account](#delete-the-record-of-an-erased-account).
- `native` runs the auth session. Throw for a result that is neither a success nor a
  cancellation, because `cancelled` tells the user that they cancelled.
- `loginClaims` allows one automatic sign-in per request, so a sign-in that returns without
  a session shows an error instead of a loop. The default is `sessionStorage` on web and
  memory on native.

Call `deactivate()` on a runtime that you replace. `SuiteRuntimeProvider` does that for you.

`runtime.store` is a `SuiteConnectedAppsStore` with `getSnapshot` and `subscribe`. Only its
newest load publishes a list, and an operation makes every earlier load old. The last good
list stays after a cancelled, denied or failed operation. `error.source` tells a failed load
from a failed operation, and `error.details` holds what the server sent. `error.retryAfterMs` is
the whole wait that a `Retry-After` named. It is absent without one, and with a transport whose
errors have no `retryAfterMs`. `ApiError` and `HttpError` of `@baukit/api-runtime` have it.

`runtime.notices` is a `SuiteNoticeStore`. It keeps the last notice of a link or connection for a
screen that does not use `runtime.store`, so you need no notice store of your own. Give `receive` the
two tokens from the URL of the screen, and call `clear` when the notice has been seen:

```ts
const shouldAnnounce = runtime.notices.receive({ suiteResult, suiteError });
const notice = runtime.notices.getSnapshot();
if (notice?.errorCode != null) showError(notice.errorCode);
```

`errorCode` is the code of the server or of the client. `suite_code_invalid` means that the connection
is not valid any more, so ask the user to connect again. `suite_link_account_mismatch` means that the
connection belongs to another account. A token works once. Give it either to `notices` or, with
`useConnectedApps`, to `store`.

### A transport that loads with its first request

The transport may load your API client on demand. The client checks the account before it calls the
transport. While the module loads another account can sign in, and `sessionSubject` binds a request
only from the start of its `fetch`. So ask again after the load, otherwise the request goes out with
the token of the new account:

```ts
import { retryableOnce } from '@baukit/async';
import { createSuiteRuntime, SuiteFlowError } from '@baukit/suite-client';

// ./suite-transport exports suiteFetchTransport({ fetch: api.fetch, basePath })
const loadTransport = retryableOnce(async () => (await import('./suite-transport')).suiteTransport);
const isCurrentIdentity = () => currentSubject() === subject;

const runtime = createSuiteRuntime({
  transport: {
    accountBound: true,
    async request(method, path, body, options) {
      const transport = await loadTransport();
      if (!isCurrentIdentity()) throw new SuiteFlowError('unauthenticated');
      return transport.request(method, path, body, options);
    },
  },
  isCurrentIdentity,
  ...rest,
});
```

`retryableOnce` loads the module once and tries again after a failed load.

### Delete the record of an erased account

A sign-out keeps the record of a started connection on purpose, so the user can finish it after the
next sign-in. An account deletion has to delete it. Call `deleteSuiteOAuthRecord` with the same port,
product and subject as `createSuiteOAuthStorage`:

```ts
import { deleteSuiteOAuthRecord } from '@baukit/suite-client/oauth-storage';

await deleteSuiteOAuthRecord(port, { product: 'alpha', subject: erasedProfileId });
```

It takes the account as an argument because a cleanup often runs after the sign-out, when nobody is
signed in. It succeeds when there is no record, so you can repeat it. It throws `suite_unavailable`
when the storage fails.

Generated products call it in the `erase` hook of `src/local-data.ts`. That hook gets the profile ID
of the server and runs again after a failure and after a restart. Their `src/suite-connection.ts`
exports `suiteConnectionStorage(profileId)`. Pass its result to the runtime as `storage`.

## React hooks

Put the runtime into `SuiteRuntimeProvider`, then use one hook per screen:

```tsx
import { useConnectedApps } from '@baukit/suite-client/react';

const { peers, links, busyPeer, busyAction, error, notice, connect, run } = useConnectedApps({
  noticeToken,
  onAnnounce: announceNotice,
});
const result = await run('beta', 'disconnected', (client) => client.disconnect(linkId));
if (result === 'done') closeDialog();
```

- `useConnectedApps` loads on mount. `connect` and `run` never reject: read `error` and
  `notice`. Map `notice.kind` to your own text. Both resolve with `done`, `failed` or
  `skipped`, and a connect that the user cancelled is `done`. `notice` and the error of an
  operation are cleared when the screen unmounts.
- Give a "Try again" button `onClick={() => void load({ passNetworkHold: true })}`. The requests then go
  out although network failures hold the origin in `@baukit/api-runtime`. Never pass the option on a timer
  or an app resume. A transport of your own must hand its fourth argument on to `fetch`.
- `connect` and `run` count as a press, and so do `approve` and `deny` of `useSuiteAuthorize`. Their requests
  go out without an option, so call them only when a person pressed a button. In `run`, send the change with
  the client that the callback gets. The load after `connect` and `run`, the load on mount, the reload on
  resume and the automatic approval stay held back. For a change outside of `run`, use
  `client.forPress()`.
- A second press after a lost answer is safe for `connect`, `approve`, `deny` and for a disconnect, a change
  of the settings, a re-enable and a replay. The server ends an older open request, completes a request once
  and limits replays. Only `test` sends a second test event, which gives no reward.
- When the screen unmounts, `useConnectedApps` drops a connect whose sign-in has not opened. No other
  app opens then, the result is `skipped` and there is no notice. A tab screen of Expo Router stays
  mounted, so pass `focused: useIsFocused()`. Once the sign-in window opened, losing the focus has no
  effect and the result still arrives. Without the hooks, pass a `signal` to `connect` of the store or
  the session and abort it when the user leaves. The session then answers `cancelled` with
  `dropped: true`.
- `useSuiteRefreshOnResume(subscribe)` reloads when the user comes back to the app. A
  navigation library that keeps a screen mounted reports its focus separately. Call `load`
  there, and skip the first focus, because the hook loads on mount already.
- `useSuiteAuthorize({ query, restoring, signedIn, auth })` runs the consent page. `auth` has
  `signIn`, `signOut` and `displayName`. Reject from `signIn` when the sign-in fails.
  The `failed` state has the `code` of that error, so reject with a `CodedError` of your own to
  tell a failed sign-in from a failed account switch. An error without a code becomes
  `suite_unavailable`. Show a button that calls `approve` in the `redirect` state. A browser can
  restore this page when the user presses Back, and the button then follows the same URL again.
- `useSuiteLinked({ url, restoring, signedIn, auth, onConnectedApps })` completes the
  callback. On native, build `url` with `suiteLinkedUrl(runtime, params)`. When the page stays open
  and gets the callback of another connection, it completes that one.
- Both page hooks have `retry`. Its requests go out although network failures hold the origin, so call
  it for a press only. Offer it in the `login` state too, for a user who presses Back
  at the identity provider.

Only `signedIn: false` starts a sign-in. An `unauthenticated` failure does not. After
`profile_erased` the consent page waits for the user, also when your 401 handler signed out.
Offer `switchAccount` there.
`suiteIntentRoute(scheme, intent)` maps a native intent to a route, and
`defaultSuiteReplayDate`, `clampSuiteReplayDate` and `isSuiteReplayDate` cover the replay
date picker.

## Pages and native intents

Use `parseSuiteAuthorizeQuery` before constructing `SuiteAuthorizeMachine`.
Its states cover login, consent, auto-approval, account hint mismatch, denial,
framed-page refusal and native consent that must open the web page. Render those
states in the product UI. Build one machine per account and call `end()` when the page closes or
the account changes. The machine then sends nothing, drops late answers and errors, and stays
`ended`. It ends by itself only when a request finds that the account is gone. A question that
nobody answers sends no request and would stay on screen for the next account, so start the page
over for each account, for example with the account as the React `key`. An effect that calls
`end()` in its cleanup has to build a new machine when it runs again, as in React's StrictMode.
`useSuiteAuthorize` does both when each account has its own runtime. In the `ended` state
show no error, and take the peer and the account name off the screen. A tab that did not notice
the other sign-in can offer a reload there. An approval that the user did not
click carries `automatic: true`, and the server refuses it with `suite_link_account_mismatch`
when the hint does not name the signed-in account. `switchSuiteAccount` logs out before starting login. The `logout` you pass must sign out
without leaving the page and make the next login force re-authentication. With
`@baukit/auth-web` pass `() => client.logout({ endIdpSession: false }).then(() => undefined)`;
the default `logout()` navigates to the IdP and cancels or loses the login that follows.

`SuiteLinkedMachine` keeps the callback URL in memory and asks the product to scrub
codes from history. Wait for identity restoration, then call `restore`. Completion
runs once, refreshes connected apps and creates a notice in `SuiteNavigationStore`.
Scope that store to the product's authenticated session. Pass `platform`. On `web` the
`returnPath` of the `login` state leaves out the one-time code, because a web sign-in stores
that path. After the sign-in the connection ends with `suite_code_invalid`, so word the text
of that code as a request to connect again.

`createSuiteNativeIntentValidator(scheme)` permits only the suite authorize and linked
pages. Pass the scheme the build registered (`appScheme()` in generated products), not the
product name, so a dev build on `<scheme>-dev` gets its own suite returns. `openSuitePeer` tries the peer scheme before the configured web fallback.
HTTPS is required unless the product explicitly enables loopback HTTP.

Register `suiteMessages` with `@baukit/localization-core`. Products replace
`{product}` and render labels for their own event types. Message key and interpolation
parity is checked across `en`, `de` and `es`.

## Test your pages with an account change

`@baukit/suite-client/conformance` exports `createSuiteAccountConformanceTests(adapter)`. It
returns plain async cases without a test runner. They open your authorize and linked page as one
account and sign in another one while the preview loads, while the question is open, while the
approval runs and while the code is redeemed. They fail when a request carries the token of
the second account, when its browser is redirected, when it sees the name of the first one, when it
is not asked itself, or when a late refusal of the first approval changes its page.

```ts
import { createSuiteAccountConformanceTests } from '@baukit/suite-client/conformance';

describe('suite pages when the account changes', () => {
  for (const { name, run } of createSuiteAccountConformanceTests(adapter)) it(name, run);
});
```

`adapter.origin` is the origin of your return URLs. `adapter.open(scenario)` mounts your page at
`scenario.path`, signed in as `scenario.account`, with your own client and session. Give
`scenario.fetch` to your client as its network, and store `scenario.inFlight` where your product
keeps a started connection of that account. The kit knows the account of a request from
`Authorization: Bearer <account.token>`. A product with a cookie session adds that header in its
fake network, from the account that is signed in when the request leaves. The page that `open`
returns has:

- `signIn(account)`, which changes the account the way your product does it
- `approve()`, which presses the button and does not wait for the answer
- `settle()`, which waits for rendering and pending work
- `text()`, the text a user can read. The consent has to name `account.displayName`
- `navigations()`, every address the page left for
- `close()`

## Hosted authorize URLs

Use `validateSuiteAuthorizePeer(peer, options)` when loading peer configuration.
`peer` has `webUrl` and optional `authorizeUrl`. The latter is the full hosted
page URL, including the authorizing product ID. HTTPS is required; enable
`options.allowLoopback` for loopback HTTP development. Credentials, queries and
fragments are rejected.

```ts
import { suiteAuthorizeUrl, validateSuiteAuthorizePeer } from '@baukit/suite-client';

const peer = {
  webUrl: 'https://beta.example',
  authorizeUrl: 'https://account.example/suite/authorize/beta',
};
validateSuiteAuthorizePeer(peer);
const url = suiteAuthorizeUrl(peer, {
  client: 'alpha',
  state,
  codeChallenge,
  hint,
  hintDomain,
});
```

The configured path is preserved, including a trailing slash. The query uses
`client`, `state`, `code_challenge`, optional `hint` and `hint_domain`.
Without `authorizeUrl`, the endpoint stays `${webUrl}/suite/authorize`.
`SuiteClient.start` already returns the server's configured `authorizeUrl`;
`SuiteSession` uses it directly. Products building URLs themselves can use the
helper. Keep the local authorize page for deployments without hosted consent.

## Peer metadata at config time

The dependency-free `@baukit/suite-client/peers` subpath has ESM and CommonJS
exports. Expo config plugins can require it without loading the client or its
dependencies. Products own their peers file; none ships in this package.

```js
const { readFileSync } = require('node:fs');
const { parsePeersFile, peerLinkQuerySchemes } = require('@baukit/suite-client/peers');

const peers = parsePeersFile(JSON.parse(readFileSync(peersPath, 'utf8')));
const schemes = peerLinkQuerySchemes(peers, ownAppId);
```

`parsePeersFile(json: unknown): PeerMetadata[]` validates the schema-version-1
file with the Rust registry rules. `peerLinkQuerySchemes(peers: readonly
PeerMetadata[], ownAppId: string): string[]` excludes the own app by id, then
deduplicates and sorts schemes. Use the result for iOS
`LSApplicationQueriesSchemes` and Android `<queries>`. The adoption guide has a
config plugin that preserves existing entries.

See [suite adoption](../../../docs/platform/suite-events.md) for server wiring
and the protocol contract. This package adds no CLI template capability.

## Offline entitlement tickets

Import `verifyTicket` and `TicketVerificationError` from
`@baukit/suite-client/entitlements`. Pass the compact ticket, trusted `TicketJwks`
and `{ issuer, audience, now }`, with `now` in Unix seconds. The result is
`TicketClaims`; compare its `sub` with the current suite subject before granting
access. Products own public-key refresh and ticket storage.

Verification uses pure JavaScript Ed25519 on web and Hermes, without WebCrypto or
Node globals. It enforces the hub's strict expiry, seven-day maximum lifetime,
60-second issue-time allowance and exact claims schema. See
[platform adoption](../../../docs/platform/platform-receiver.md) for server setup
and stable error codes.
