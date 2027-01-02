# Build the web and mobile frontend

At the end of this page you know which `@baukit/*` packages a generated web or Expo app already uses, what each one owns, and what stays in your product. It is for product developers working in the `web/` or `mobile/` directory of a product that `baukit new` rendered.

Every package here is a library, not a framework. Products keep their components, routes, copy and visual design. The packages hold the parts that must behave the same in every product: contrast checks, focus handling, locale resolution, consent, cache rules and the security policy.

## Design tokens and `no-raw-color`

`@baukit/ui-tokens` validates a token document, checks contrast in light and dark themes and compiles tokens to CSS variables or React Native values.

The web template runs `pnpm run tokens` before every build. That script, `templates/web/web/scripts/generate-tokens.mjs`, calls `parseTokens`, `checkContrast` and `checkSemanticContrastMatrix` with `DEFAULT_SEMANTIC_CONTRAST_REQUIREMENTS`, then writes `src/tokens.css` with `toCssVariables`. A token pair below 4.5:1 for text fails the build.

Colors stay out of components through the `no-raw-color` rule. `webApp` and `mobileApp` from `@baukit/eslint-config` turn it on. Name the files that may hold colors when they differ from the template's:

```js
export default webApp({ root: import.meta.dirname, tokenFiles: ['src/theme/tokens.css'] });
```

The rule reports hex, `rgb()` and `hsl()` values anywhere in app code. Put a new color in the token file, not in a component. The ui-tokens README lists the rule's options and the vertical layout helpers `getUsableContentHeight` and `isShortViewport`.

## Accessibility

`@baukit/a11y-core` owns overlay focus, inert background content, announcements, reduced motion, route focus and keyboard movement through groups. React Native code imports the package root. Plain React web code imports `@baukit/a11y-core/web`, which loads no React Native code.

The web template uses it in two places:

- `src/accessible-dialog.tsx` uses `useFocusTrap`, `useInert` and `useSingleFlight` from `@baukit/a11y-core/web`.
- `src/navigation-shell.tsx` uses `createRouteFocusController` to move focus to the new page heading after a route change.

Screens in the mobile template pass `useRouteHeadingFocus(headingRef, ready)` from `@baukit/a11y-core` to Expo Router's `useFocusEffect`.

A native page or dialog with a text field uses `KeyboardAwareScrollView` as its outermost scroll view, inside a `KeyboardAwareView`. Put a field and the button that belongs to it in a `KeyboardGroup`, and both stay above the keyboard while the field grows. Pass the text of a multiline field as `value`: on iOS, React Native 0.86 never grows a field that starts empty and has no `value`. All three come from `@baukit/a11y-core/native`. With sign-in and a backend, the mobile template shows them in `src/permissions/account-page.tsx`, `src/permissions/page-dialog.tsx` and `src/activity/archive-form.tsx`. Otherwise the open keyboard covers fields and buttons, and people cannot scroll to them. A dialog is a `Dialog` from the same entry, not a plain `Modal`, and needs its own `KeyboardAwareView` and `KeyboardAwareScrollView`. The README says how [one dialog follows another](../../typescript/packages/a11y-core/README.md#a-dialog-for-ios-android-and-the-browser). The [package README](../../typescript/packages/a11y-core/README.md#fields-and-buttons-above-the-keyboard) has the code for each case.

The web template's Playwright suite runs axe on every route, overlay and route state in `e2e/qa.config.ts` and fails on any WCAG 2.2 level A or AA violation. `qa-smoke` also opens every page in `STATIC_ROUTES` from `src/routes.ts` and fails on an uncaught exception or a console error. Chromium logs every 4xx or 5xx response as a console error, so the smoke has no allowlist for them: stub each API call a page makes in `qaConfig.apiStubs`. An empty state the API answers with 404 fails the smoke, so either stub it with the empty success body or have the API answer it with 200 and an empty body. The mobile template's `eslint.config.js` turns on every `eslint-plugin-react-native-a11y` rule, and `pnpm lint` allows no warnings. A product with a web or mobile client also gets `docs/accessibility-statement.md`, a German (BFSG) and English accessibility statement with `TODO(owner)` fields to fill before launch.

The same suite fails each API call of a route, once with a 500 and once with a dropped connection. The page must show a `role="alert"` with a button or a link, and using it must bring the page back. `LoadFailure` in `src/app-panels.tsx` is the template's version. A page that loads nothing from the API, such as the settings page, sets `loadsNothing` with the reason in `e2e/qa.config.ts`. `qa-route-state` then holds every API call open and expects the settled page instead of a loading text.

A separate run compares a few screens and components with committed screenshots in a pinned browser image, in light and dark. After a design change, run `pnpm test:screenshots:update` and review the changed images.

The [accessibility contract](../platform/accessibility-contract.md) states what a product must meet and names the export for each rule that has shared code.

## Explore the UI at random

`make ui-explore` builds the web app in e2e mode, serves it and lets [Bombadil](https://github.com/antithesishq/bombadil) click, type, scroll and navigate at random. After each action it checks the properties that `web/e2e/explore/spec.ts` exports. A run takes 60 seconds. `make ui-explore UI_EXPLORE_TIME=10m` runs longer. A product without a backend has no root `Makefile` and uses `make -f make/baukit.mk ui-explore`.

The server answers the API from the stubs in `web/e2e/qa.config.ts`, the same ones the Playwright specs use, and the page has the same Content Security Policy as in the preview. When the product has sign-in, the run switches between signed out and signed in with the `authentication` entry of that file. No real credential is involved.

These properties come with the template:

| Property | Fails when |
| --- | --- |
| `noUncaughtExceptions`, `noUnhandledPromiseRejections`, `noConsoleErrors` | the page throws, drops a rejected promise or calls `console.error` |
| `noHttpErrorCodes` | a page load answers with a 4xx or 5xx status |
| `pageIsNotBlank` | the page shows no text for 10 seconds |
| `loadingEnds` | a text with "Loading" stays for 10 seconds |
| `noRawValues` | a text contains `undefined`, `NaN` or `[object Object]` |
| `noTranslationKeys` | a text is a key of the translation catalog, such as `status.retry` |
| `noHorizontalOverflow` | the page is wider than the window |
| `escapeClosesTheDialog` | a dialog is still open 5 seconds after Escape, unless `dialogsThatStayOpen` lists it or Escape closed an open `select` list |
| `listedDialogsHaveAButton` | a dialog in `dialogsThatStayOpen` shows no enabled button in the tab order for 5 seconds |
| `everyApiCallHasAStub` | the app calls an API path that `qa.config.ts` does not stub. The output names the method and the path |

Some dialogs stay open on Escape on purpose, such as a question that a game cannot go on without. List them in `web/e2e/qa.config.ts`, by the `data-testid` of the dialog element or by its exact accessible name:

```ts
dialogsThatStayOpen: [
  { testId: 'round-question', reason: 'The round cannot go on without an answer.' },
],
```

Each entry needs a reason. An entry with a blank reason excuses nothing. Give the user a button in the dialog, because the exploration fails without one. A product test has to name each entry as a quoted text or a whole pattern, since the exploration reaches a dialog only by chance. The unit test `web/e2e/explore/dialogs.test.ts` fails for an entry without a reason and for one that no test under `web/src` or `web/e2e` names. Do not put such a dialog into `overlays`, because `qa-overlay-dismiss` closes every overlay with Escape. An unlisted dialog that opens a listed one on Escape, such as "Discard your changes?", still has to close itself, or needs an entry too.

`spec.ts` belongs to the product. The other files of the directory belong to the template, and `baukit check template-files` fails when they change. Export your own properties and actions there. To drop a template property, export the ones you want by name instead of `*`:

```ts
import { always } from '@antithesishq/bombadil';
import { extract } from '@antithesishq/bombadil/browser';

const total = extract(({ document }) => document.querySelector('#total')?.textContent ?? '0');
export const totalIsNeverNegative = always(() => !total.current.startsWith('-'));
```

Write the file extension in every relative import that `spec.ts` reaches. Bombadil does not resolve an import without it.

Imports in `spec.ts`, and in every file it reaches, stand at the top. While the spec loads, it cannot use `URL`, `URLSearchParams` or `btoa`. Both are [limits of Bombadil](#limits-of-bombadil).

The first violation ends the run, and the target fails. The output lists every action up to the violation, names the property with the value that broke it, and gives the path of the trace. `bombadil browser inspect` opens the trace and shows each action with a screenshot. Read the finding, then write a Playwright spec that fails on it and commit that spec with the fix, because the next random run takes another path.

A run also fails when it made fewer than 2.5 steps per second that are not `Waiting`, which is 150 in 60 seconds. The template's spec waits while a page is blank, loads or still has to close a dialog, so an app that never gets out of such a state is hardly explored and shows no violation. Six apps made 6 to 19 of these steps per second, and an app whose run mostly waited made 1. The minimum lies about 2.5 times away from both, so a host at half speed still passes. When a run fails this way, open the trace with `bombadil browser inspect` and look at the page on which the waits start.

Bombadil also prints a reproduce command of its own. That run can diverge from the first one, and its exit 0 does not mean that the violation is fixed.

On Linux, the server and the browser run in a network namespace without a way out. The browser counts as online there, and requests to outside addresses fail at once. On macOS, or with `BAUKIT_E2E_NETWORK_ISOLATION=0`, Chrome also contacts Google hosts on its own.

`.github/workflows/ui-explore.yml` runs 10 minutes every Sunday and keeps the trace of a failed run as an artifact. The schedule is weekly to save hosted runner minutes, and you can start the workflow by hand at any time. It is not part of the quality gate, because a random run can fail on code that a pull request did not touch. The gate type-checks and lints the files, and `web/scripts/ui-explore.test.mjs` loads `spec.ts` in Bombadil. Bombadil loads the spec before it starts Chrome, so this test needs neither a browser nor a server and takes about 0.1 seconds. It finds an import or a fixture that Bombadil cannot load. It does not run the code inside `extract`.

### Limits of Bombadil

- It turns an import into a call at the line of the import. An import below the first use of its name throws `access of uninitialized binding`, although the module standard allows it.
- The spec loads in Bombadil's own script engine, which has no web functions. `URL`, `URLSearchParams` and `btoa` throw `is not defined` there. Build a query string with a template string. Inside `extract` and custom actions the code runs in the page and has all of them.
- It has no build for Windows or for Macs with an Intel processor.
- It stops its Chrome on Ctrl-C only ([issue 551](https://github.com/antithesishq/bombadil/issues/551)), so `ui-explore.mjs` stops Chrome after every other end.
- Before the first action it waits 5 seconds for a screenshot of Chrome and [does not retry](https://github.com/antithesishq/bombadil/blob/v0.8.1/lib/bombadil-browser/src/browser.rs#L1557-L1568). `ui-explore.mjs` starts it again after that error, at most twice, and prints each restart. After the third failure the run exits 1 with Bombadil's message.
- `bombadil browser inspect` listens on every network interface of your machine and asks for no login. Stop it when you are done.

## Navigation

`@baukit/navigation` draws a collapsible navigation shell for React DOM, from `@baukit/navigation/web`, and for React Native. Products pass routes, copy, icon renderers and tokens. The package imports no router, icon library or Tailwind. Both templates wrap it in `src/navigation-shell.tsx`. ADR [0005](../adr/0005-shared-application-navigation.md) records why the shell is shared and the routing is not.

[Build navigation](navigation.md) has the rules: hit areas, routes and `parseAppRoute`, `backOrReplace`, the profile menu, route focus, reduced motion and the browser checks.

## Localization

`@baukit/localization-core` resolves a locale from a preference and a supported list, compares catalog keys across languages, and builds `Intl` formatters with an explicit locale. It also handles civil dates and zoned local times. Products bring the catalogs and the copy.

In the mobile template, `src/localization/i18n.ts` calls `normalizeLocalePreference` and `resolveLocale`, and `src/localization/catalogs.test.ts` fails when a catalog misses a key. Order two RFC 3339 timestamps with `compareInstants(left, right)`. Comparing the texts is wrong when the offset or the number of fraction digits differs. It throws `RangeError` for a text that is not a timestamp.

The [localization contract](../platform/localization-contract.md) holds the rules for fallback, stable codes and date handling.

## Preferences

`@baukit/preferences-core` defines typed preferences, how each one updates and in which order side effects run. Products provide the definitions, a storage adapter and the effects.

`appearancePreferenceDefinitions` defines the color mode and two accent colors, and `createLastUsedAppearance` keeps the last used ones on the device for the first paint. `deriveAccentRoles` from `@baukit/ui-tokens` turns a picked color into a background, its text color, and readable colors for text and controls. Test your presets with `checkAccentPresets`, and one derived set of colors with `checkAccentRoles`. Both return every pair below its contrast limit. `deriveSwitchColors` does the same work for the native Android switch, whose knob lies on the track and on the card. Render the track it returns, because it moves a track on which no knob is readable.

`@baukit/preferences-core/settings` holds the groups of a settings page, their order and their names. The tests of both templates pass the rendered groups to `checkSettingsGroups`. [Settings and appearance](../migrations/settings-contract.md) lists the groups.

The mobile template keeps appearance, locale and analytics consent in `src/app-preferences.ts`, stored in a `RecordStore` from `@baukit/data-contracts`. When a sync writes these preferences, [show them](data-and-sync.md#show-synced-preferences) with `refresh()`. The preferences-core README covers update modes, migration and the adapter test suite.

## Analytics and consent

`@baukit/analytics-core` is the port. It holds the consent gate, the event allowlist, the property scrubber and the buffer. `@baukit/analytics-posthog-web` and `@baukit/analytics-posthog-native` are the PostHog transports. They only see events that already passed the core.

The web template's `src/analytics.ts` builds an `AnalyticsClient` with a `NoopTransport`, so a new product sends nothing until you add a transport and an allowlist. The mobile template's `src/analytics.ts` persists identity with `HydratedAnalyticsStorage` from `@baukit/analytics-posthog-native/storage`.

In products with sign-in, `@baukit/api-runtime/consent` stores the account's choice on the server.

Consent, identity and what may never leave the device are rules, not code choices. Read the [analytics privacy contract](../platform/analytics-privacy-contract.md) before you add an event. The [privacy guide](privacy.md) covers the server side.

## Offline web apps

`@baukit/pwa-web` decides the cache strategy for a service worker request. The decision is a pure function of method, URL, mode, destination and headers, so tests run in Node. The worker never stores a page under its own address, nor an answer with `no-store` or `private`, except for the paths in `storedPaths`.

The generated web app ships without a service worker. To add one, follow the steps in `templates/web/web/README.md`: add `@baukit/pwa-web`, set `capabilities.pwa = true` in `baukit.toml`, and run `pnpm build:sw`. The script `scripts/build-sw.mjs` copies `@baukit/pwa-web/worker` to `public/baukit-pwa-worker.js`. Your own `sw.js` loads it with `importScripts` and registers `createFetchListener({...})` as its `fetch` listener. The listener leaves every request that is not a GET to the browser. Requests with an `Authorization` header and every `/auth/session/*` call stay network only. `baukit doctor` checks the worker build when the capability is on.

On a slow first visit Chromium can leave a page without a worker until the next navigation, and its files are then missing offline. `reportLoadedFiles()` in the page and `createLoadedFilesListener({...})` as the worker's `message` listener close that gap. A product generated with `--pwa` already calls the first one. The [package README](../../typescript/packages/pwa-web/README.md#files-of-the-first-visit) shows the worker part.

A tab that was open before a deployment still asks for the lazy chunks of its own build. `createBuildCache({...})` stores all scripts and stylesheets of a build at `install` and deletes them at `activate`, when no tab uses them any more. The build writes their list into the first line of `dist/sw.js` with `build-sw.mjs --list-files`. Do not call `skipWaiting`, because the new worker then deletes files that open tabs need. The [package README](../../typescript/packages/pwa-web/README.md#updates-and-open-tabs) shows the worker.

### Test it with Playwright

- A test server that listens on `127.0.0.1` with a random port needs `http://127.0.0.1:PORT` as its address, not `http://localhost:PORT`. The browser asks `::1` first for `localhost`, and another program can hold the same port there. The page then loads from that program or fails with `net::ERR_INVALID_HTTP_RESPONSE`. `listen(0, 'localhost')` has the same fault, because it binds only one of the two addresses. Service workers also run on `http://127.0.0.1`. When a test needs two sites, let the second server listen on `::1` and open `http://[::1]:PORT`.
- In WebKit, `context.route` doesn't see a request that the page sends through a service worker. The request reaches the server without the stub, while Chromium still asks the route. Create the context with `serviceWorkers: 'block'` for specs that stub the API, or let the test server answer.
- WebKit and Chromium open at most six HTTP/1.1 connections to one server. Six answers that a spec holds back block every later request to that server, also a script or a page.
- After `context.setOffline(true)`, the WebKit of Playwright 1.63.0 fails `page.reload()` and `page.goto()` with `WebKit encountered an internal error`, also when the service worker has an answer. Playwright 1.66.1 passes.

### Storage quota in Chromium tests

Each Playwright context in Chromium is a private window. It shares a random 15 to 20 % of the machine's memory, and one site gets a third of that. A benchmark that fills IndexedDB or the Cache API can therefore pass once and fail the next time with `QuotaExceededError`. Set the quota yourself:

```ts
const devtools = await context.newCDPSession(page);
await devtools.send('Storage.overrideQuotaForOrigin', { origin, quotaSize: 20_000_000_000 });
```

`navigator.storage.estimate()` doesn't show this limit. It reports 10 GiB with and without the override. `Storage.getUsageAndQuota` returns the real one.

## Content Security Policy with `@baukit/csp`

`@baukit/csp` builds the policy that web builds and mobile web exports serve. The package owns the directives. The product only lists its origins. ADR [0006](../adr/0006-browser-token-handling.md) section 7 records why scripts never get `'unsafe-inline'`.

The web image is the same in every environment, so the policy is split. The build fixes everything that the bundle decides, and the image fills in the origins when it starts.

In the web template, `csp/origins.ts` names a slot for each runtime origin with `policySlot`:

- `api` is `@API_URL@`
- `issuer` is `@OIDC_ISSUER@` for OIDC products, and `@LOCAL_OIDC_ISSUER@` for Clerk and WorkOS, which drops out when the variable is unset
- `analytics` is `@POSTHOG_HOST@`
- `media` is `@MEDIA_ORIGIN@`
- `suiteHub` is `@SUITE_HUB_API_URL@`

Clerk and WorkOS products add vendor origins there too. Clerk's frontend API is the `@CLERK_PUBLISHABLE_KEY@` slot, which the image fills with the host the key encodes.

Clerk's browser SDK runs its timers in a worker from a `blob:` URL, and [Clerk's CSP guide](https://clerk.com/docs/guides/secure/best-practices/csp-headers) asks for `blob:` in `worker-src`. The templates set `blobWorkers: true` for Clerk, and the policy of every other product keeps `worker-src 'self'`. Without the option, Chromium blocks the worker and the SDK does not fall back to the timers of the page. It refreshes the session once after the page loads and never again, also while the tab is in front. `getToken()` still works. An app that hosts Clerk's script itself needs the option too. The payment page policy keeps `worker-src 'self'`.

The build then does three things:

1. The Vite plugin in `csp/vite-plugin.ts` hashes every inline script with `inlineScripts` and `hashSource`, calls `contentSecurityPolicyTemplate` and writes `dist/csp-template.txt`, one directive per line.
2. `node csp/check-build.ts dist` runs as part of `pnpm build` and fails when an inline script has no hash in the template.
3. The plugin adds `integrity` to every script, and the check fails when a script has no purpose in `csp/script-inventory.json`. Run `pnpm run scripts:inventory` after adding one.

Browsers post violations to `/csp-reports`, which nginx logs as JSON lines. No log of the web image holds a code from an address: a request for `/invite/CODE?token=x` is `GET /invite/*` in the access log, with its time and status. Apps with embedded payment fields set `PAYMENT_PROVIDER`; see [PCI DSS SAQ A](pci-saq-a.md).

`contentSecurityPolicyTemplate` throws on any script source that is not a `'sha256-...'` hash, and `assertProductionOrigins` still checks the fixed vendor origins. `frame-ancestors` is `'none'`, so no other site can frame the app.

At start, `web/nginx/30-baukit-runtime.sh` in the image reads each `BAUKIT_WEB_<NAME>` value listed in `web/nginx/runtime-values.conf`. It refuses a value that is not a plain absolute https URL and names the variable in the log. Then it writes `/runtime-config.json` for the app and fills each slot with the value's origin. An unset optional value drops out of both, and a directive left with no source becomes `'none'`. nginx sends the policy on every response with `SECURITY_HEADERS`: COOP and CORP `same-origin` (see [popup sign-in](#sign-in-through-a-popup) for the exception), `nosniff` and `Referrer-Policy: no-referrer`. `vite preview` fills the same template from the local environment, and the dev server sends `developmentContentSecurityPolicy`, which adds inline styles and the HMR socket.

A value in `runtime-values.conf` is `required`, `optional` or `required-unless:<NAME>`. The last form lets a value stay unset when the named one is set. The Clerk key and the WorkOS client ID use it with `LOCAL_OIDC_ISSUER`, so one Clerk or WorkOS image can sign in against a Keycloak realm on a lab or testing cluster. The image refuses to start with `BAUKIT_WEB_LOCAL_OIDC_ISSUER` unless `BAUKIT_WEB_ENVIRONMENT` is `local` or `testing`, and the app shows its config error screen on the same condition. The chart sets `BAUKIT_WEB_ENVIRONMENT` from `deploymentEnvironment`. The [deploying guide](deploying.md) describes the testing overlay.

### Runtime values in the page

Link previews read the HTML and run no script, so `og:image` needs an absolute address before the app starts. Write `@NAME@` in `index.html`, where `NAME` is a line in `runtime-values.conf` or `product.d/*.values`:

```html
<meta property="og:image" content="@PUBLIC_URL@/og.png" />
```

At start the script writes the page to `/tmp/baukit-web/index.html` with the whole value in each slot, escaped for HTML, and nginx serves that copy. An unset optional value leaves nothing in its place. A slot that no runtime value declares stops the start. Text inside `<script>` and `<style>` stays as it is, because the policy allows it by its hash. `pnpm dev` and `vite preview` show the slot unfilled.

### Sign in through a popup

`Cross-Origin-Opener-Policy: same-origin` cuts a popup on another origin from the page that opened it, so a sign-in popup can never hand its result back. If your app signs in through a popup, set `POPUP_SIGN_IN` to `true`. It is a runtime value like the others, so it is `web.runtime.POPUP_SIGN_IN` in the chart and `BAUKIT_WEB_POPUP_SIGN_IN` for the image and `vite preview`. It is off by default.

With it, every page sends `same-origin-allow-popups`. The callback sends no opener policy at all, because the popup arrives there from the identity provider and even `same-origin-allow-popups` would cut it off. A request counts as the callback when its query has `state` with `code` or `error`, on any path. The provider must therefore answer in the query, not in the fragment.

If you open the popup before you know the provider's address, start it on `/sign-in-popup.html`. Put an empty page with that name into `web/public/` and set `popup.location.href` afterwards. This page sends no opener policy either. The browser cuts off a popup that starts on any other page of your app. WebKit also cuts off one that starts on the empty page of `window.open('')`.

You give up part of the isolation:

- A page your app opens in a popup keeps a `window.opener` reference. It can navigate your app's window to another address and send it messages. Check `event.origin` on every message, and keep `rel="noopener"` on links to other sites.
- Anyone can add `?state=x&code=y` to an address of your app and open it from their own page. That window has no opener policy, so the other page keeps a reference to it, can navigate it and can count its frames. It still cannot read the page, and `frame-ancestors 'none'` still blocks framing.

Leave it off when your app signs in with a redirect, as the template's OIDC client does.

When your app talks to a new origin, add a line to `web/nginx/product.d/<name>.values`, a slot to `csp/origins.ts` and a key to `src/runtime-config.ts`. Do not edit the directives.

## Web image

`baukit generate dockerfile` renders `web/Dockerfile` and `web/Dockerfile.dockerignore`, and doctor fails when either drifts from the render. Build from the product root with `docker build -f web/Dockerfile .`. The build runs `pnpm install --frozen-lockfile` and `pnpm build` on Node, then copies `dist/` into an unprivileged nginx image that runs as uid 101 on port 8080. `[web.image] extra_inputs` in `baukit.toml` lists files outside `web/` that the build reads; the [manifest guide](manifest.md) has the rules.

The image runs with a read-only root filesystem and no capabilities. Only `/tmp` and `/var/cache/nginx` need to be writable. `/healthz` answers 200, `/runtime-config.json` is `no-store`, `/assets/*` is immutable for a year, and every other path serves `index.html` with `no-cache`, so deep links work. Product routes and headers go in `web/nginx/product.d/*.conf`; the template owns the rest of `web/nginx/`.

`sh web/scripts/image-smoke.sh` builds the image, runs it read-only as uid 101 and checks those routes and headers with curl. It also checks that a missing `BAUKIT_WEB_API_URL` and the value `https://x;y` both stop the start. For an Expo web export behind the same nginx files, pass the app directory, its Dockerfile and the nginx directory: `sh web/scripts/image-smoke.sh mobile mobile/Dockerfile.web web/nginx`. Serve `/_expo/static/` in `product.d/*.conf` with the cache header of `/assets/` and a 404 for a missing file. The chart's web component sets the `BAUKIT_WEB_*` variables from `web.runtime`; the [deploying guide](deploying.md) covers the rest of the chart.

## Parse untrusted data with `@baukit/type-guards`

Anything from the network, storage or a URL is `unknown` until a guard says otherwise. `@baukit/type-guards` has no dependencies and exports `isRecord`, `isString`, `isNonEmptyString`, `isBoolean`, `isSafeInteger`, `isNonNegativeSafeInteger`, `isStringArray`, `nullable` and `isOneOf`. `parseJson` parses a text and checks it with a guard in one call. This snippet is from the package README:

```ts
import { isNonEmptyString, isRecord } from '@baukit/type-guards';

function subject(claims: unknown): string | undefined {
  if (!isRecord(claims)) return undefined;
  return isNonEmptyString(claims['sub']) ? claims['sub'] : undefined;
}
```

`isRecord` accepts plain objects only, not `null` and not arrays. `baukit check` rejects `as unknown as T` in TypeScript, so a guard is the only way to narrow parsed JSON.

Throw `CodedError` for a failure that callers tell apart, test for it with `hasErrorCode` and map the code to a translated text. Do not compare `error.message` or show it to users.

`@baukit/api-runtime` throws `CodedError('account_changed')` once `sessionSubject` names another account than at the start of the request. The runtime then doesn't send or repeat the request. An answer that arrives after the switch doesn't reach the caller either, whether it succeeded or failed, and neither does a body that the caller reads after it. The server can have done that request. A late `profile_erased` stays an `ApiError`. A stream that you read from `response.body` yourself isn't checked. The generated web and mobile apps pass this option and change its value in the same tick as the session. After a 401 the runtime asks `tokenProvider` for the current token again. A request is repeated only when the old and the new token name the same `sub`, also while the subject is unset after a token renewal. When a token names none, the subject must be set and unchanged. A component of the old account that starts a new request after the switch still gets the new account's token. `createAccountSession` from `@baukit/auth-native` refuses that token. Test for it with `isAccountChangedError`, show the translated `status.accountChanged` text and load the data again. The auth-web reason `account_changed` isn't a sign-out. Another account is already signed in, so close the old account's data and load the profile again.

## Handle promises with `@baukit/async`

- `runInBackground(promise, onError)` runs work you do not await and passes a rejection to `onError`.
- `ignoreFailure(promise, reason)` is for a failure that does not matter. Call `reportIgnoredFailures(telemetry)` once at startup to see these failures during a debug session.
- `retryableOnce(load)` shares one load between callers and tries again after a failed one.
- `createCallQueue()` runs calls one at a time, in the order they were requested. A failed call does not stop the next.
- `useAsyncData` and `useAsyncAction` from `@baukit/async/react` replace hand-written busy flags. Apps with React Query keep `useQuery` and `useMutation`.

### A new `QueryClient` needs a new key

`useQuery` and `useMutation` create their observer once per mounted component, with the client of that moment. When `QueryClientProvider` later gets another client, a mounted component keeps reading the old one, with the data of the old account. If you create a client per account, put a key above everything that reads it:

```tsx
<QueryClientProvider client={client}>
  <AccountPages key={accountId} />
</QueryClientProvider>
```

A changed key mounts the tree again and runs its effects again. Keep a page that takes a one-time code from its address outside the key. Otherwise it sends the code a second time when the sign-in changes the account, and the server refuses it.

## Lint with `@baukit/eslint-config`

An `eslint.config.js` calls one factory for its package:

```js
import { mobileApp } from '@baukit/eslint-config';

export default mobileApp({ root: import.meta.dirname });
```

- `webApp` is for a React app on Vite. It includes `eslint-plugin-jsx-a11y`, `no-raw-color` and `baukit/no-reloading-link`.
- `mobileApp` is for an Expo app. It includes `eslint-plugin-react-native-a11y` and `no-raw-color`. `baukit/no-missing-hermes-api` fails on a call to an API that Hermes lacks, `baukit/no-missing-device-crypto` on the global `crypto` and on random `uuid` functions, and `baukit/secure-store-key` on a key that SecureStore rejects. All three throw on a device and pass in Jest. Three more rules check [Back](navigation.md#back-in-an-expo-router-app).
- `extension` is for a browser extension and includes `eslint-plugin-jsx-a11y`.
- `library` is for packages and tools without an app. Name the packages that a mobile app loads in `deviceFiles`, for example `['packages/shared/src/**/*.ts']`. They get the three rules for code on a device.

All of them include `baukit/no-text-instant-order`, which fails on `<`, `>` and `localeCompare` between two timestamp texts. Use `compareInstants` there. The [eslint-config README](../../typescript/packages/eslint-config/README.md) lists what each rule accepts.

Each one covers sources, tests, e2e specs, scripts and config files, so the lint script is `eslint . --max-warnings=0`. The mobile app runs `pnpm run routes` first, because type-aware rules read the generated route types. The tsconfig extends `@baukit/eslint-config/tsconfig/strict.json`. Add your own rules after the factory's. Do not turn a shared rule off: `baukit check` fails on it, and `baukit-lint-audit` compares the effective config of every tracked file with the factory's. The strict gate runs that audit as its `lint-audit` step.

## Format with `baukit-format`

`baukit-format` checks every file prettier formats in an app, also before `git add`, against `@baukit/eslint-config/prettier`, and `baukit-format --write` rewrites them. The strict gate runs it as its `ts-format` step. Generated files need `@generated` in their first 5 lines.

## Find unused code and clones

Each app has a `knip.json`. `corepack pnpm exec knip --production` fails on files, exports and types that only tests use, and on import cycles. The strict gate runs it as `ts-unused`, other products in CI. The strict gate's `ts-duplicates` step fails when a branch adds a copy of existing code, and passes for clones the merge base already has.

A module only tests import, such as a TypeScript copy of a backend rule that a conformance test runs against shared fixtures, is test code. Name it `*.test-support.ts` or `*.test-support.tsx` and knip skips it in production mode. Vitest does not run it as a test, and lint treats it as production code. The web app also skips `src/test-*.ts` and the mobile app `src/test/**`. An existing product adds `"!**/*.test-support.*!"` to `project` in each `knip.json`.

## Multi-step onboarding

Baukit ships no onboarding flow engine. Two pieces of shared code apply when you build one:

- Store the draft as `{ version, stepId, answers }` and read it back through type guards. Treat a missing, malformed or older-version draft as its own outcome instead of casting it to the current type.
- Write the records a completed onboarding creates in one backend transaction, with an idempotency key, so a retry after a timeout does not create them twice. The [replay-safe mutations contract](../platform/replay-safe-mutations.md) describes the key handling.

## Calendar export

Baukit has no iCalendar encoder. The [calendar export recipe](../platform/calendar-export-recipe.md) names the libraries to use and the shared zoned-time vectors to test against.

## Reference

- [`@baukit/ui-tokens`](../../typescript/packages/ui-tokens/README.md)
- [`@baukit/a11y-core`](../../typescript/packages/a11y-core/README.md)
- [`@baukit/navigation`](../../typescript/packages/navigation/README.md)
- [`@baukit/localization-core`](../../typescript/packages/localization-core/README.md)
- [`@baukit/preferences-core`](../../typescript/packages/preferences-core/README.md)
- [`@baukit/analytics-core`](../../typescript/packages/analytics-core/README.md)
- [`@baukit/analytics-posthog-web`](../../typescript/packages/analytics-posthog-web/README.md)
- [`@baukit/analytics-posthog-native`](../../typescript/packages/analytics-posthog-native/README.md)
- [`@baukit/pwa-web`](../../typescript/packages/pwa-web/README.md)
- [`@baukit/csp`](../../typescript/packages/csp/README.md)
- [`@baukit/type-guards`](../../typescript/packages/type-guards/README.md)
- [`@baukit/async`](../../typescript/packages/async/README.md)
- [`@baukit/eslint-config`](../../typescript/packages/eslint-config/README.md)
- [Accessibility contract](../platform/accessibility-contract.md)
- [Localization contract](../platform/localization-contract.md)
- [Analytics privacy contract](../platform/analytics-privacy-contract.md)
- [Replay-safe mutations](../platform/replay-safe-mutations.md)
- [Calendar export recipe](../platform/calendar-export-recipe.md)
- [ADR 0005: shared application navigation](../adr/0005-shared-application-navigation.md)
- [ADR 0006: browser token handling](../adr/0006-browser-token-handling.md)
- [ADR 0028: TypeScript package format](../adr/0028-typescript-package-format.md)
- Web template: [`templates/web/web/README.md`](../../templates/web/web/README.md)
- Mobile template: [`templates/mobile/mobile/README.md`](../../templates/mobile/mobile/README.md)
