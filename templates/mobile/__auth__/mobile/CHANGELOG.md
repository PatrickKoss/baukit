# Changelog

## Unreleased

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

{% if context.pwa and not context.web %}### Added

- Telemetry gets each distinct failure once that the sign-in client of the web build hides behind its retries.

{% endif %}### Fixed

{% if context.backend %}- The account pages keep a text field and its button above the keyboard, also while the field grows.
- "Choose at least one permission." disappears as soon as one is ticked. Before, it stayed until the next attempt to save. Copy `mobile/src/permissions/access-fields.tsx`.
{% endif %}- The start of local data has its own texts for a damaged account list and for a deletion that did not finish.
- A QA build passes on the failures that the sign-in client hides behind its retries.

## [0.54.0] - 2026-12-31

### Added

- A `memory` route can set `opensAt` so the Expo web build opens that page after sign-in and `useHeldParams` returns the one-time code.
- The signed-out page reports when an account deletion got no answer and offers to delete that data on the device.
{% if context.backend %}- The permissions page shows and edits daily limits, chosen items ("Only chosen items") and an "Ask me first" choice for each askable permission of assistants and API tokens, and its dialogs scroll between system bars.
- The Activity page shows pending action answers and can offer archived entries when `archive: true` is set in `src/activity/options.ts` (off by default).
{% endif %}
### Changed

- The error text for `account_changed` no longer claims that nothing was saved.

### Fixed

{% if context.pwa and not context.web %}- A link opened directly in the web build no longer also opens the start tab behind the page. The app waits for the saved session before it shows its screens. Before, both pages loaded their data. Copy `mobile/src/session-wait.tsx` and its test, and merge `mobile/app/_layout.tsx`.
{% endif %}- In the web build the title in the bar of the navigator is plain text and no longer a second `h1`. iOS and Android keep it. Copy `mobile/src/bar-title.tsx` and its test, and merge `mobile/app/_layout.tsx`.
- The start page has a heading, the name of the product, and focus moves to it when the page opens. Merge `mobile/app/(tabs)/index.tsx`.
- The settings page of the web build has one `h1`, and its groups are `h2`. Copy `mobile/src/settings/settings-screen.tsx`.
- The choices in the settings have a border with at least 3:1 contrast. Before, it was close to the background color. Copy `mobile/src/settings/choice-group.tsx`.
{% if context.backend %}- The permissions and activity pages end above an open keyboard, and the first tap on a button works while it is open. Before, the keyboard covered the end of the page, and the first tap only closed the keyboard. Copy `mobile/src/permissions/`.
- The input fields of the permissions page have a border with at least 3:1 contrast. Copy `mobile/src/permissions/styles.ts`.
- In the web build focus moves to the title of the permissions and activity pages when they open. Before, it stayed where it was. Copy `mobile/src/permissions/account-page.tsx`.
- In the web build a screen reader finds a dialog of the permissions page once, with its title as the name. Before, a dialog without a name lay around it. On iOS and Android nothing changes.
- In the web build the sections of the permissions and activity pages and the title of a dialog are `h2`, and the entries and groups in them are `h3`. Before, every heading was an `h1`. Copy `mobile/src/permissions/` and `mobile/src/activity/`.
{% endif %}
## [0.53.0] - 2026-12-29
{% if context.pwa and context.auth_clerk %}
### Fixed

- Clerk: the policy of the web build allows `blob:` in `worker-src`, because Clerk's browser SDK runs its timers in such a worker. Before, Chromium blocked the worker with two errors in the console, and the SDK refreshed the session once after the page loaded and never again. `getToken()` still worked. Copy `mobile/scripts/csp.mjs` and its test.
{% endif %}
## [0.52.0] - 2026-12-25

### Changed

- `clearSession({ reason: 'profile_erased', erased })` requires `erased`, and `deleteProfile` requires `profileId`. An end of the session without a name could leave the data of a deleted profile on the device. Copy `mobile/src/delete-profile.ts` and its test, and merge `AuthTokenClient` in `mobile/src/authenticated-api.ts`.
- In the web build, "Create account" first asks the provider whether the browser is signed in there. The app says "Opening registration…" until the form opens. `SignInClient` has the optional method `opensRegistration()`, and `settings/copy.ts` the text `openingRegistration` (en, de). The native apps open the form at once.
- `createAuthenticatedApiRuntime` requires `sessionSubject`, and `apiFetch` is an `AccountBoundFetch`.

### Added

- The sign-in screen says why the provider refused a sign-in, and offers to go on with the signed-in account or to sign out first. It offers "Create account" when the registration is open.

### Fixed

- The Expo web build opens the local data of a signed-in person. Before, the page said "Could not open your local data.", because Expo SecureStore does nothing in a browser and Expo SQLite refuses long file names there. The web build now uses IndexedDB and localStorage. Follow step 83 of the upgrade guide.
- Deleting a profile also deletes its saved language, colors and analytics choice from the device, on phones too. Before, the app looked for them under the account of the sign-in provider instead of the profile, so they stayed. They now go with the local data of the profile, also when the profile was deleted on another device or the app finishes a deletion after a restart. Merge `erasePartition` in `mobile/src/local-data.ts` and `deleteProfile` in `mobile/src/delete-profile.ts`. A record that an earlier deletion left stays until the app is removed.
- When local data does not open or cannot be deleted, the app sends a crash report with the reason and the names and codes of the errors. Before, the cause was lost. Copy the new `mobile/src/local-data-failure.ts`, and call `reportLocalDataFailure` in `mobile/src/local-data.ts`.
- When the server says that an account is erased after that account signed out or the next one signed in, its local data is deleted. Before, it stayed on the device. The current session and its data stay. Copy the new `mobile/src/erased-profiles.ts` and `mobile/src/account-erasure.test.tsx`. Take `onOtherProfileErased` from `mobile/src/authenticated-api.ts` with its test and pass it in `mobile/src/api.ts`, and pass `otherErasures` to `useSessionPersistence` in `mobile/src/local-data.ts`. Follow step 66 of the upgrade guide.
- A session that starts while the app shows "Your session expired" opens its data. Before, the app kept the old reason when the session came without a tap on "Sign in", or when the last session expired after the tap. The page then waited until a restart. `useAuth()` never has a session and `sessionExpiredReason` at the same time. `mobile/app/_layout.tsx` passes `client: authClient` to the local data, so an erasure starts at the event. It deletes the data of the profile that `erased` names, never the open partition or the last account seen, and an app ends that session through `createAccountSession(authClient, subject)`. `mobile/src/auth.ts` stores the `AccountState` of `subscribeAccountState` from `@baukit/auth-native`.
- A page with a record in its path, such as `items/[id]`, starts anew when a link opens another record. Before, a page in a section or directly in the tabs stayed open with the draft of the last one. Set `screenLayout={pageOfOneRecord}` from `@baukit/navigation/expo-router` on `Tabs` in `mobile/app/(tabs)/_layout.tsx` and on the `Stack` of each section. The root `Stack` keeps `pageOfOneAccount`, which includes it. Copy `mobile/src/page-of-one-account.tsx` with its test and the new `mobile/src/record-page.test.tsx`, and take the mock of `@baukit/navigation/expo-router` in `account-erasure.test.tsx`, `authenticated-layout.test.tsx` and `memory-route.test.tsx`.
- On Android, Back from a page below a section, such as `/workspace/privacy`, shows the start page of the section when the app opened the page from a link after the sign-in or after it restored the session. Before, Back closed the app. Copy `mobile/src/sign-in-return.ts` and the new `mobile/src/link-back.test.tsx`.
- In the web build with WorkOS, the app says why a sign-in ended when the person declined or WorkOS refused it, and offers to start over. Before, it only showed the sign-in button again.
- The deletion of an account also deletes the record of a suite connection that the account started. A sign-out keeps it. Copy the new `mobile/src/suite-connection.ts`, call `eraseSuiteConnection(subject)` in the `erase` hook of `mobile/src/local-data.ts`, and pass `suiteConnectionStorage(profileId)` to `createSuiteRuntime` as `storage`.
- The Expo web build keeps the account when it opens while the sign-in provider or the server cannot be reached. The sign-in screen says so, offers a retry and shows no account data. The app asks again by itself, at once when the network returns. Before, it ended at the sign-in. `useAuth()` has `sessionUnavailable` and `retrySession` for your own screens.
- When another tab signs in another account while the sign-in provider cannot be reached, the Expo web build closes the data of the account before and offers a retry. The retry signs in the new account. Before, this tab showed the sign-in with an error.
- A signed-in person who starts the app without network, or while the server fails, gets their local data. A token refresh no longer hides it, and a late 401 or 403 from `/me` closes it.
- The Expo web build opens a link after the sign-in, also when the session expired on a page. A sign-out drops the page. The browser keeps the path and only the query parameters that `SIGN_IN_QUERY` in `mobile/src/routes.ts` names, at first none.
- The address of the Expo web build no longer keeps the `code` and `state` of the provider after a sign-in. `mobile/index.ts` takes them out before Expo Router loads. With Clerk this is about the local and lab sign-in, because a Clerk production instance puts neither into the address.
- The web build of the mobile app stays on the opened page when the session comes back before the router has left that page. Before, it could open the start screen when the session came back at once. Copy `mobile/src/sign-in-return.ts`, `session-restore.test.tsx` and the new `session-before-router.test.tsx`.
- When another account signs in and the one before never signed out, Android does not open the link of the one before again. Before, it could when the change came in a React transition. `useLinkForOneAccount` takes the subject of the signed-in account instead of a boolean. Copy `mobile/src/sign-in-return.ts` and the new `mobile/src/link-next-account.test.tsx`, and change the call in `mobile/app/_layout.tsx`.
- Android no longer opens the link that started the app for the next account, when the account before had opened another link in the running app. This could happen when Android created the activity anew without ending the app. A newer link that waits for the sign-in stays when Android creates the activity anew. Before, it was lost. Copy `mobile/src/opened-link.ts`, `opened-link.test.ts` and `link-next-account.test.tsx`.
- A link that was opened signed out, or the `returnTo` of the sign-in screen, still opens after the sign-in when the system ended the app while the browser was open. Before, the start screen opened. The device keeps the route for at most 30 minutes, without the query of the link. Copy the new `mobile/src/kept-route.ts` and `link-after-restart.test.tsx`, and take `mobile/src/opened-link.ts` and `sign-in-return.ts` from a fresh render.
- A page that works signed out and has parameters, such as an invitation with a code, closes when the session that saw it ends or another account follows. Before, it stayed open for the next account. When Android creates the activity anew during the sign-in, the link of such a page opens again. Copy the new `mobile/src/page-of-one-account.tsx` and `page-of-one-account.test.tsx`, add `screenLayout={pageOfOneAccount}` to the `Stack` in `mobile/app/_layout.tsx`, and copy `link-next-account.test.tsx`.
- A route whose path holds a secret, such as `/invite/[token]`, no longer reaches the storage of the device or the browser while it waits for the sign-in. `ROUTE_STORAGE` in `mobile/src/routes.ts` says for each route with a placeholder in `LINKABLE_ROUTES` whether the app may store it, and the typecheck fails without an entry. After a restart, or the page load of a sign-in in the web build, such a link does not open by itself. Copy the new `mobile/src/memory-route.test.tsx`, and take `mobile/src/kept-route.ts`, `web-sign-in-return.ts` and the new parts of `routes.ts` from a fresh render.

## [0.51.4] - 2026-12-23

### Fixed

- The PWA loads the next account when another tab signs in, instead of showing the signed-out screen.
- The mobile PWA keeps an account, and its preferences, that signed in in another tab while the one before was signing out.
- When another account signs in during a running sign-out, its sign-out button and menu entry work right away. Before, they stayed disabled until the old sign-out settled.
- The PWA shows and announces "Finishing sign-in…" on the sign-in screen until the sign-in is done.
- When a sign-in of the PWA stopped, for example by a reload, the account from before stays signed in and the app says "Sign-in did not finish. Sign in again." on the sign-in screen and above the tabs.
- In QA builds, an account that signs in while the old session is still being cleared stays signed in.
- When the local data cannot be opened, a retry button opens it again.
- A link that starts the Android app opens its screen after the app restored the session, also when Android reports the link late. Before, the app could open the start screen. The screen gets the query of the link, such as a one-time code, exactly once. Copy the new `mobile/src/opened-link.ts`, `opened-link.test.ts`, `cold-link.test.tsx` and `link-query.test.tsx`, and take `mobile/src/sign-in-return.ts`, `session-restore.test.tsx` and `mobile/app/+native-intent.ts` from a fresh render. If your `redirectSystemPath` handles more links, keep that code in `redirectPath` and call `rememberStartLink` and `rememberLaterLink` as the template does. Android calls `redirectPath` again for a late link, so it has to give the same result when it runs twice. If your start screen `/` redirects to another screen, a late link does not open. List each screen that a link opens in `LINKABLE_ROUTES` of `mobile/src/routes.ts`.
- When Android ended the app in the background, a start from the recent apps or the launcher no longer opens the link that first started it. A link tapped at that moment opens. Copy the new `mobile/plugins/with-fresh-start-link.cjs` and `mobile/scripts/fresh-start-link.test.mjs`, register the plugin in `mobile/app.config.ts`, add the test to `test:scripts` and prebuild again.
- A link that waits for the sign-in is dropped when the user goes to a screen that needs no session, such as an invitation, and when the session ends behind an onboarding.
- In the PWA, the Keycloak sign-in page opens in the light or dark mode of the app, as in the native app. Before, it followed the device. Copy `mobile/src/sign-in/browser-client.ts` and `mobile/src/web-sign-in-storage.test.ts`.
- With Clerk, the Android app stays on the sign-in screen when Clerk's hosted sign-in calls it back, and opens the `returnTo` screen or the start screen with the session. Before, Expo Router showed "Unmatched Route". Take `mobile/app/+native-intent.ts` and the new `mobile/src/callback-return.test.tsx` from a fresh render. With another provider, copy only the test.

### Changed

- In the native app, a link that arrives while nobody is signed in opens its screen after the next sign-in. Before, the app opened the start screen. The app uses a link once and keeps it, with its query and without its fragment, only in memory. A sign-out, an account deletion and an expired session drop it, so the next account starts on the start screen. When the sign-in screen also has a `returnTo`, the newer of the two wins. The Expo web build still opens the start screen. The files are those of the link entry under Fixed.
- Requests are bound to the confirmed profile and unbound in the tick in which the session changes. New text `status.accountChanged` (en, de).
- A failed sign-out shows an error and keeps the account, its data and its preferences.
- A running sign-out shows a status text and disables the button and the menu entry. Two clicks in the same moment send one sign-out. New texts `signingOut`, `finishingSignIn` and `signInStopped` (en, de) in `settings/copy.ts`.
- `SignInClient` in `sign-in/port.ts` has the optional method `hasCallback()`, and `initialize()` rejects with the new `SignInStoppedError` when a sign-in of the PWA stopped. `useAuth()` has `signInStopped`.
- These files belong together. Take them from a fresh render and merge your own changes back into the screens and the text files.
  - Mobile, in `mobile/app/`: `_layout.tsx`, `(auth)/sign-in.tsx`, `(tabs)/_layout.tsx`, `(tabs)/index.tsx`, `(tabs)/profile.tsx`. In `mobile/src/`: `api-session.ts`, `auth.ts`, `authenticated-api.ts`, `delete-profile.ts`, `local-data.ts`, `next-account.ts`, `preference-sign-out.ts`, `profile-failure.tsx`, `profile-menu.tsx`, `server-profile.ts`, `settings/copy.ts`, `localization/en.ts`, `localization/de.ts`, `sign-in/port.ts`, `sign-in/qa-bootstrap.ts`, and `sign-in/browser-client.ts` when the product has it.
  - Mobile tests, in `mobile/src/`: `account-erasure.test.tsx`, `api-account-switch.test.ts`, `api-session.test.ts`, `authenticated-api.test.ts`, `authenticated-layout.test.tsx`, `local-data-blocked.test.tsx`, `local-data.test.tsx`, `oidc-auth.test.tsx`, `preference-sign-out.test.ts`, `profile-navigation.test.tsx`, `server-profile.test.tsx`, `sign-in-layout.test.tsx`, `tab-layout.test.tsx`, `sign-in/qa-bootstrap.test.ts`, with Clerk also `sign-in/production.test.tsx`, and `sign-in/browser-client.test.ts` and `web-sign-in-return.test.tsx` when the product has them.
  - `mobile/docs/local-data-retention.md`, which says whose data is deleted after `profile_erased`.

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

- `erasePartition` in `src/local-data.ts` deletes the database with `deleteExpoSqliteDatabase`. A repeated deletion succeeds when the file is already gone, and no `-wal` file with user data stays behind. `SQLite.deleteDatabaseAsync` did neither, so an erasure that stopped halfway could never finish. Copy the function.
- A profile deletion that stopped halfway is finished at the next start of the app, also when another account signs in. This part of the fix is in `@baukit/data-contracts`.

## [0.46.0] - 2026-12-14

- `src/delete-profile.ts` and `src/auth.ts` bind the deletion, its sign-out and the sign-out button to the account they started with, through `createAccountSession` from `@baukit/auth-native/account`. A deletion no longer reaches an account that signed in meanwhile, and a late sign-out keeps it. `SignInClient` has the new method `session()`.

## [0.45.0] - 2026-12-13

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

- `src/auth-storage.ts` stores sessions with `WHEN_UNLOCKED_THIS_DEVICE_ONLY`, so an iOS backup cannot move them to another device. A session that exists at the update keeps its old keychain class until the next sign-in.

## [0.37.0] - 2026-12-03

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

- Security: `auth-storage.ts` throws `WebTokenStorageRefused` on web and no longer falls back to `localStorage`. iOS and Android keep `expo-secure-store`.
{% if context.pwa and not context.web %}- The Expo web build signs in through `@baukit/auth-web`: {% if context.auth_oidc %}`BrowserSessionClient` against the backend `/auth/session` routes{% elif context.auth_clerk %}`ClerkWebClient` with no token cache{% else %}`WorkOsWebClient`{% endif %} in production, and `BrowserSessionClient` with the local realm in development. `src/sign-in/browser-client.ts` maps the browser client onto `SignInClient`, and `src/web-sign-in-storage.test.ts` fails if a token reaches browser storage. `corepack pnpm web` starts the web build on the declared web port.
- Migration: add `@baukit/auth-web`{% if context.auth_clerk %} and `@clerk/clerk-js`{% elif context.auth_workos %} and `@workos-inc/authkit-js`{% endif %} to `mobile/package.json`, copy `src/api-base-url.ts`, `src/sign-in/browser-client.ts` and the guard test, and take the `Platform.OS === 'web'` branch in {% if context.auth_oidc %}`src/auth.ts`{% else %}`src/sign-in/local.ts` and `src/sign-in/production.ts`{% endif %}. Register the web origin, with or without a trailing `/`, as a redirect URI for the `-web` client. Signed-in web users sign in once more after the update.
{% endif %}
## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

- Lints with `@baukit/eslint-config` and builds the web export's CSP with `@baukit/csp`.

## [0.18.3] - 2026-11-07

- The app config cases moved from `scripts/sign-in-config.test.mjs` to `src/app-config.test.ts` under Jest. The node test keeps the Metro cases. `check-production-bundle.mjs` passes the caught error as `cause`.

## [0.18.2] - 2026-11-06

- Metro refuses a `BAUKIT_QA_BUILD` set in a `mobile/.env*` file. The app config passes the local realm only to development and QA builds and `apiBaseUrl` only when `EXPO_PUBLIC_API_URL` is set. `check:bundle` exports with `--clear` and `mobile/.env` loaded, and scans the Expo web export and copied public files.

## [0.18.1] - 2026-11-05

- Generated mobile apps pin Expo 57.0.32, expo-router 57.0.30, expo-constants 57.0.23 and @expo/metro-runtime 57.0.18, the SDK 57 patch releases, and list those releases in `minimumReleaseAgeExclude` until they are a day old.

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

- Generated mobile apps pin Expo 57.0.31 and expo-router 57.0.29 to match Expo dependency checks.

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

- Generated mobile apps pin Expo 57.0.30, expo-auth-session 57.0.16, expo-constants 57.0.22,
  expo-linking 57.0.13, expo-router 57.0.28 and @expo/metro-runtime 57.0.17.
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

- Select the {{ context.auth_provider }} adapter through the shared authentication contract.

## [0.8.0] - 2026-10-07

- Update Expo SDK 57 patches to match Expo compatibility checks.

## [0.7.3] - 2026-10-05

- Use dot-separated OIDC keys directly. Remove the colon-to-dot storage rewrite.

## [0.7.2] - 2026-10-05

- Use a valid SecureStore key for the local-data registry so identity bootstrap can open its partition.
- Wait for polling and accessibility effects in profile deletion tests.

## [0.7.0] - tag v0.7.0

baukit 0.7.0
2026-10-04

- Clear committed erasure keys and poll pending deletions automatically. Distinguish unsent requests and expired status tokens.
- Add confirmed profile and sign-in account deletion, durable retries, local account cleanup, and accessible pending and error states in English and German.
