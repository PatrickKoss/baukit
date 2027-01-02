# Changelog

## Unreleased

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

### Added

- Telemetry gets each distinct failure once that the sign-in client hides behind its retries. It holds no message of the provider, and a missing network or a sign-out is not reported.

### Fixed

{% if context.backend %}- "Choose at least one permission." disappears as soon as one is ticked. Before, it stayed until the next attempt to save. Copy `web/src/permissions/access-fields.tsx`.
{% endif %}- A browser that heard nothing of an account deletion deletes its local data at the next start.
- The start of local data has its own texts for a damaged account list and for a deletion that did not finish.

## [0.54.0] - 2026-12-31

### Added

- A page whose query holds a one-time code opens again after sign-in when the parameter is named in `SIGN_IN_SECRETS` and read with `useHeldParams`.
- The signed-out page reports when an account deletion got no answer and offers to delete that data on the device.
{% if context.backend %}- The permissions page shows and edits daily limits, chosen items ("Only chosen items") and an "Ask me first" choice for each askable permission of assistants and API tokens. `TextField` accepts `inputMode`.
- The Activity page shows pending action answers and can offer archived entries when `archive: true` is set in `src/activity/options.ts` (off by default).
{% endif %}
### Changed

- The error text for `account_changed` no longer claims that nothing was saved.

### Fixed

- The accessibility scan of the browser tests also measures text that is scrolled out of an open dialog. Before, it reported such text as not measurable. Copy `web/e2e/tests/qa.ts` and `web/e2e/tests/qa-popup-contrast.spec.ts`.
{% if context.backend %}- The forms for API tokens and assistants fit a narrow window with large text.
- The general browser tests pass when the Activity page offers archived entries. Copy `web/e2e/qa-activity.ts`.
{% endif %}
## [0.53.0] - 2026-12-29
{% if context.auth_clerk %}
### Fixed

- Clerk: the policy allows `blob:` in `worker-src`, because Clerk's browser SDK runs its timers in such a worker. Before, Chromium blocked the worker with two errors in the console, and the SDK refreshed the session once after the page loaded and never again. `getToken()` still worked. Copy `web/csp/vite-plugin.ts` and its test, and set `blobWorkers: true` in `web/vite.config.ts`.
{% endif %}
## [0.52.0] - 2026-12-25

### Fixed

- When the server says that an account is erased after that account signed out or the next one signed in, its local data is deleted. Before, it stayed on the device. The current session and its data stay. Copy the new `web/src/erased-profiles.ts` and `web/src/account-erasure.test.tsx`. Take `onOtherProfileErased` from `web/src/authenticated-api.ts` with its test and pass it in `web/src/api.ts`, and pass `otherErasures` to `useSessionPersistence` in `web/src/local-data.ts`. Follow step 66 of the upgrade guide.
- When another tab reports an erased account just as this tab finishes a sign-in, the data of that account is deleted here too. Pass `client: authClient` to the local data in `web/src/auth-session.ts`, and copy `web/src/account-erasure.test.tsx`.
- The content of a detail page starts anew when the address opens another record. Before, a form there kept the draft of the last one. `DetailRouteStateView` requires `record`, the id from the address. Copy `web/src/route-state-view.tsx` and its new test, and pass `record` where you use it.
- WorkOS: the app says why a sign-in ended when the person declined or WorkOS refused it, and offers to start over. Before, it only showed the sign-in button again.
- The deletion of an account also deletes the record of a suite connection that the account started. A sign-out keeps it. Copy the new `web/src/suite-connection.ts`, call `eraseSuiteConnection(subject)` in the `erase` hook of `web/src/local-data.ts`, and pass `suiteConnectionStorage(profileId)` to `createSuiteRuntime` as `storage`.
- Clerk and WorkOS: a page that opens while the provider cannot be reached keeps the account and shows a retry button. Before, it showed the sign-in.

### Changed

- `clearSession({ reason: 'profile_erased', erased })` requires `erased`, and `deleteProfile` requires `profileId`. An end of the session without a name could leave the data of a deleted profile on the device. Copy `web/src/delete-profile.ts`, its test, `web/src/delete-profile-route.tsx`, and merge `AuthTokenClient` in `web/src/authenticated-api.ts`.
- "Create account" first asks the provider whether the browser is signed in there. The app says "Opening registration…" until the form opens. `sign-in/port.ts` has the new method `opensRegistration()`, and `settings/copy.ts` the text `openingRegistration` (en, de).
- `createAuthenticatedApiRuntime` requires `sessionSubject`, and `apiFetch` is an `AccountBoundFetch`.

## [0.51.4] - 2026-12-23

### Fixed

- When another account signs in during a running sign-out, its sign-out button works right away. Before, it stayed disabled until the old sign-out settled.
- While a sign-in finishes, the app shows a status text instead of the account from before or the sign-in button. It loads no account meanwhile.
- A sign-in that a reload stopped shows "Sign-in did not finish. Sign in again." The account from before stays signed in.
- When another tab cleared the session during a sign-out that failed, the text says that the server did not confirm the sign-out. Before, it said "You are still signed in." next to the sign-in button.
- A failed sign-out is forgotten when the session ends later in another way, for example in another tab. Before, the app still said that the server did not confirm the sign-out.
- When the local account data cannot be opened, a retry button opens it again.
- The Keycloak sign-in page opens in the light or dark mode of the app. Before, it followed the device. Copy `web/src/sign-in/provider-client.ts` and the new `web/src/sign-in/appearance.test.ts`.

### Changed

- Requests are bound to the confirmed profile and unbound in the tick in which the session changes. New text `status.accountChanged` (en, de).
- A failed sign-out shows an error and keeps the account, its data and its preferences.
- The status text of a sign-in or sign-out appears in a region that is always on the page, because some screen readers skip a region that appears with its text. `styles.css` takes the margin from an empty region.
- A running sign-out shows a status text and disables the button and the menu entry. Two clicks in the same moment send one sign-out. New text `signingOut` (en, de) in `settings/copy.ts`.
- New texts `signOutFailed`, `signOutUnconfirmed`, `finishingSignIn` and `signInStopped` (en, de) in `settings/copy.ts`.
- `SignInClient` in `sign-in/port.ts` needs `hasCallback()`. Tests that mock `./auth` need `hasCallback: () => false`.
- These files belong together. Take them from a fresh render and merge your own changes back into the screens and the text files.
  - Web, in `web/src/`: `App.tsx`, `app-panels.tsx`, `api-session.ts`, `auth-session.ts`, `authenticated-api.ts`, `delete-profile.ts`, `identity-panel.tsx`, `local-data.ts`, `profile-menu.ts`, `settings/copy.ts`, `styles.css`, `localization/en.ts`, `localization/de.ts`, `sign-in/port.ts`, `sign-in/provider-client.ts`.
  - Web tests, in `web/src/`: `App.test.tsx`, `accessibility.test.tsx`, `account-erasure.test.tsx`, `api-session.test.ts`, `api.test.ts`, `app-panels.test.tsx`, `authenticated-api.test.ts`, `consent-startup.test.tsx`, `local-data.test.tsx`, `profile-menu.test.ts`, with Clerk also `sign-in/production.test.ts`.
- Products with a backend: `e2e/faults/refresh-cancel.spec.ts` reloads until no refresh answers `503`, because the backend now reserves a session while it refreshes. The old spec reloaded once and could fail. Copy it.
- `docs/local-data-retention.md` says whose data is deleted after `profile_erased`. Copy it.

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

- A profile deletion that stopped halfway is finished at the next start of the app, also when another account signs in. The fix is in `@baukit/data-contracts`, so there is nothing to copy.

## [0.46.0] - 2026-12-14

## [0.45.0] - 2026-12-13

- A failed `/me` load, a failed consent load and a failed items load show a retry button. Retry after a
  failed session refresh also loads the user again.
- The delete-profile link keeps the document, and a route change closes an open dialog.

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

## [0.42.0] - 2026-12-11

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

{% if not context.auth_oidc %}- `src/auth.ts` picks the sign-in adapter from the runtime config instead of Vite's `--mode`, so the production bundle carries `src/sign-in/local.ts`. `vite preview` of a production build now signs in against the local realm. `check:bundle` accepts Keycloak code in that one module only.

{% endif %}## [0.37.0] - 2026-12-03

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

## [0.31.0] - 2026-11-26

## [0.30.6] - 2026-11-26

## [0.30.5] - 2026-11-26

## [0.30.4] - 2026-11-25

## [0.30.3] - 2026-11-24

## [0.30.2] - 2026-11-24

## [0.30.1] - 2026-11-24

## [0.30.0] - 2026-11-23

## [0.29.0] - 2026-11-23

## [0.28.8] - 2026-11-22

## [0.28.7] - 2026-11-22

## [0.28.6] - 2026-11-22

## [0.28.5] - 2026-11-22

## [0.28.4] - 2026-11-19

## [0.28.3] - 2026-11-19

## [0.28.2] - 2026-11-18

## [0.28.1] - 2026-11-18

## [0.28.0] - 2026-11-17

## [0.27.4] - 2026-11-17

## [0.27.3] - 2026-11-17

## [0.27.2] - 2026-11-17

## [0.27.1] - 2026-11-17

## [0.27.0] - 2026-11-17

## [0.26.7] - 2026-11-17

## [0.26.6] - 2026-11-17

## [0.26.5] - 2026-11-17

## [0.26.4] - 2026-11-16

## [0.26.3] - 2026-11-16

## [0.26.2] - 2026-11-16

## [0.26.1] - 2026-11-16

## [0.26.0] - 2026-11-16

## [0.25.2] - 2026-11-13

## [0.25.1] - 2026-11-13

## [0.25.0] - 2026-11-13

## [0.24.0] - 2026-11-12

## [0.23.0] - 2026-11-12

## [0.22.0] - 2026-11-11

## [0.21.0] - 2026-11-10

## [0.20.0] - 2026-11-10

## [0.19.2] - 2026-11-08

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

- Breaking, security: sign-in goes through the backend browser session (ADR 0006) with `BrowserSessionClient` from `@baukit/auth-web`. The refresh token stays server side behind a `__Host-` HttpOnly cookie, the access token lives in memory only, and tabs hand a refresh over to each other instead of racing it.

## [0.18.3] - 2026-11-07

- The production sign-in adapter reads its provider key with static `import.meta.env` access. `check:bundle` builds with a random `VITE_BUNDLE_CHECK_CANARY` value and fails when the bundle carries it.

## [0.18.2] - 2026-11-06

## [0.18.1] - 2026-11-05

## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

## [0.15.0] - 2026-11-02

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

## [0.13.0] - 2026-10-31

## [0.12.2] - 2026-10-31

## [0.12.1] - 2026-10-31

## [0.12.0] - 2026-10-30

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

## [0.11.0] - 2026-10-22

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

- Document and test explicit cleanup outcomes for erased profiles so successful erasure does not imply a cleanup failure.

## [0.10.28] - 2026-10-14

## [0.10.27] - 2026-10-14

## [0.10.26] - 2026-10-13

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

## [0.10.23] - 2026-10-12

## [0.10.22] - 2026-10-12

## [0.10.21] - 2026-10-12

## [0.10.20] - 2026-10-12

## [0.10.19] - 2026-10-11

## [0.10.18] - 2026-10-11

## [0.10.17] - 2026-10-11

## [0.10.16] - 2026-10-11

## [0.10.15] - 2026-10-11

## [0.10.14] - 2026-10-11

## [0.10.13] - 2026-10-10

## [0.10.12] - 2026-10-10

## [0.10.11] - 2026-10-10

## [0.10.10] - 2026-10-10

## [0.10.9] - 2026-10-10

## [0.10.8] - 2026-10-09

## [0.10.7] - 2026-10-09

## [0.10.6] - 2026-10-09

## [0.10.5] - 2026-10-08

## [0.10.4] - 2026-10-08

## [0.10.3] - 2026-10-08

## [0.10.2] - 2026-10-08

## [0.10.1] - 2026-10-08

## [0.10.0] - 2026-10-08

- Move shipped notes out of Unreleased into their release sections.

## [0.9.0] - 2026-10-07

- Select the {{ context.auth_provider }} SDK through the shared authentication contract.

## [0.7.2] - 2026-10-05

- Wait for automatic polling before asserting calls in profile deletion tests.

## [0.7.0] - tag v0.7.0

baukit 0.7.0
2026-10-04

- Clear committed erasure keys and poll pending deletions automatically. Distinguish unsent requests and expired status tokens.
- Add confirmed profile and sign-in account deletion, durable retries, local account cleanup, and accessible pending and error states in English and German.
