# @baukit/eslint-config

## Unreleased

## 0.56.0

- typescript-eslint 8.79.0. Its strict rules now include `no-unnecessary-type-annotations`, which `eslint --fix` corrects, and `no-unsafe-never`.

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.56.0

## 0.55.0

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.55.0

## 0.54.0

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.54.0

## 0.53.0

### Added

- `webApp`, `mobileApp` and `extension` take `localized: true`, or an object with `allowedText`, `copyProps`, `ignoredComponents` and `allowedLocales`. It turns on `baukit/no-unlocalized-copy`, which reports text for users that is written in JSX or in a prop such as `aria-label`, and `baukit/no-implicit-locale-format`, which reports `toLocaleString()` without a locale and `Intl` formatters with a fixed `en-US` or `en-GB`. Both are off without the option.

### Fixed

- `baukit/no-missing-device-crypto` accepts `v4`, `v7` and the other random functions of `uuid` when every call passes its own bytes, as in `v7({ random: getRandomBytes(16) })`. Such a call never needs the global `crypto`. The rule still reports a call without `random` or `rng`, options from a variable, a function that is passed on, and `import * as uuid`.
- `baukit/no-missing-device-crypto` accepts `v1ToV6` and `v6ToV1` of `uuid`. They convert an ID and need no random bytes.

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.53.0

## 0.52.0

### Added

- `baukit/no-missing-device-crypto` in `mobileApp` reports the global `crypto` without a test for it, and imports of `uuid` that need random bytes. React Native has no global `crypto`, so both throw on a device and pass in Jest. Use `expo-crypto`.
- `library` takes `deviceFiles`, globs of packages that a mobile app loads. They get `baukit/no-missing-hermes-api`, `baukit/no-missing-device-crypto` and `baukit/secure-store-key`.

### Minor Changes

- Release the coordinated baukit 0.52.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.52.0

## 0.51.4

### Patch Changes

- `baukit-format` and `baukit-lint-audit` also check files that are not added to Git yet, unless Git ignores them. Before, a new file passed until it was committed, and the step failed only then.

### Patch Changes

- Release the coordinated baukit 0.51.4 train.
- Updated dependencies
  - @baukit/ui-tokens@0.51.4

## 0.51.3

### Patch Changes

- Release the coordinated baukit 0.51.3 train.
- Updated dependencies
  - @baukit/ui-tokens@0.51.3

## 0.51.2

### Patch Changes

- Release the coordinated baukit 0.51.2 train.
- Updated dependencies
  - @baukit/ui-tokens@0.51.2

## 0.51.1

### Patch Changes

- Release the coordinated baukit 0.51.1 train.
- Updated dependencies
  - @baukit/ui-tokens@0.51.1

## 0.51.0

### Minor Changes

- Release the coordinated baukit 0.51.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.51.0

## 0.50.0

### Minor Changes

- Release the coordinated baukit 0.50.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.50.0

## 0.49.3

### Patch Changes

- Release the coordinated baukit 0.49.3 train.
- Updated dependencies
  - @baukit/ui-tokens@0.49.3

## 0.49.2

- Update typescript-eslint from 8.75.0 to 8.76.0. It still accepts TypeScript below 6.1.

### Patch Changes

- Release the coordinated baukit 0.49.2 train.
- Updated dependencies
  - @baukit/ui-tokens@0.49.2

## 0.49.1

### Patch Changes

- Release the coordinated baukit 0.49.1 train.
- Updated dependencies
  - @baukit/ui-tokens@0.49.1

## 0.49.0

- Update typescript-eslint from 8.71.2 to 8.75.0, so the lock holds the one version that `@eslint-react` 5.30.8 needs. Products drop their typescript-eslint override.

### Minor Changes

- Release the coordinated baukit 0.49.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.49.0

## 0.48.0

- Update typescript-eslint from 8.71.0 to 8.71.2. `@typescript-eslint/no-unsafe-enum-assignment` no longer walks every nested type, which exhausted the heap of Node in packages with many zod schemas.

### Minor Changes

- Release the coordinated baukit 0.48.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.48.0

## 0.47.1

### Patch Changes

- Release the coordinated baukit 0.47.1 train.
- Updated dependencies
  - @baukit/ui-tokens@0.47.1

## 0.47.0

### Minor Changes

- Release the coordinated baukit 0.47.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.47.0

## 0.46.0

### Minor Changes

- The configs, `baukit-format` and the audit skip `playwright-report/`, `blob-report/`, `test-results/` and
  `.stryker-tmp/` at any depth. Before, `eslint .` linted the trace viewer inside a Playwright report and the
  sources in a sandbox that a stopped Stryker run left behind.
- The new rule `baukit/no-text-instant-order` fails on `<`, `<=`, `>`, `>=` and `localeCompare` between two
  strings when one is named like `created_at` or `readAt`. Text order is wrong when the offset or the
  number of fraction digits differs. Use `compareInstants` from `@baukit/localization-core`. Two fields of
  one record, such as `row.updated_at > row.pushed_at`, pass, because one writer fills both. A field that
  its own file fills with `toISOString()` passes too.
- `mobileApp` turns on `baukit/no-missing-hermes-api`, which fails on a call to an API that Hermes lacks,
  such as `signal.throwIfAborted()`, `toSorted()` or `new Intl.PluralRules()`.
- `mobileApp` turns on `baukit/secure-store-key`, which fails on a key with a character that SecureStore
  rejects.

### Minor Changes

- Release the coordinated baukit 0.46.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.46.0

## 0.45.0

### Minor Changes

- The new rule `baukit/secure-store-accessible` fails on a write to `expo-secure-store` that does not set
  `keychainAccessible`, and on code that hands the whole module over. It follows options through a
  `const` and accepts options that come from a parameter or another module.
- `baukit/no-utc-day` takes the option `today`, which also reports the day cut from
  `new Date().toISOString()`, direct or through a variable. `mobileApp` turns it on.
- `webApp` reports `baukit/no-reloading-link`: an `<a>` to a page of the app without a click handler,
  which loads the whole document again.
- `mobileApp` turns on three rules for Back. `baukit/no-bare-router-back` fails on a `router.back()` in a
  function that never asks `canGoBack`. `baukit/tabs-back-behavior` fails on `Tabs` of Expo Router
  without `backBehavior`. `baukit/no-hidden-parameter-tab` fails on a `Tabs.Screen` with a parameter in
  its name and `href: null`.

### Minor Changes

- Release the coordinated baukit 0.45.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.45.0

## 0.44.0

### Minor Changes

- Release the coordinated baukit 0.44.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.44.0

## 0.43.2

### Patch Changes

- Release the coordinated baukit 0.43.2 train.
- Updated dependencies
  - @baukit/ui-tokens@0.43.2

## 0.43.1

### Patch Changes

- Release the coordinated baukit 0.43.1 train.
- Updated dependencies
  - @baukit/ui-tokens@0.43.1

## 0.43.0

### Minor Changes

- Release the coordinated baukit 0.43.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.43.0

## 0.42.0

### Minor Changes

- Release the coordinated baukit 0.42.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.42.0

## 0.41.1

- `jsx-a11y/no-noninteractive-tabindex` lets an element with `role="region"` take `tabIndex={0}`, so a scrollable region with an accessible name can get keyboard focus, as axe's `scrollable-region-focusable` rule requires.

- `baukit-format` skips files in the directories the lint factories ignore: `dist/`, `coverage/`, `generated/`, `.expo/` and `.turbo/`. A generator's JSON output under `generated/` cannot hold an `@generated` comment, and `--write` rewrote it, so the product's regenerate-and-diff check failed.

- `webApp` takes `tanstackRouteFiles`, globs of TanStack Router file routes. On those files a route may export `Route` next to its component and throw router-core's `Redirect` or `NotFoundError`. `baukit lint-audit` accepts these options and nothing looser. Until now a product had to relax both rules in its own block, and the audit reported each route file twice.

### Patch Changes

- Release the coordinated baukit 0.41.1 train.
- Updated dependencies
  - @baukit/ui-tokens@0.41.1

## 0.41.0

- Breaking: `baukit/no-error-message-text` fails `error instanceof Error ? error.message : ...` as a value the app uses, and that includes a property of a message a worker posts. Such a worker sends a code instead, for example `{ type: 'failed', requestId, code: 'analysis_failed' }`, and the page rejects with `new CodedError(code)` from `@baukit/type-guards` and maps the code to a text.
- `baukit/prefer-async-action` names the form for an action its callers await: `runAsync` of `useAsyncAction`, or `useMutation` with `mutateAsync`.
- `baukit-format` skips `@baukit/ui-tokens` output and the copied `@baukit/pwa-web` worker by their `@generated` headers; tests pin the headers.
- `baukit-lint-audit` compares a file against the factory called with the `tokenFiles` its config passed, so a token file such as `src/palette.ts` no longer reports `expo/prefer-box-shadow` as missing.
- `webApp`, `mobileApp` and `extension` take `stableQueryDeps`, the upstream `allowlist` of `@tanstack/query/exhaustive-deps`, for an injected API client. The audit accepts it. The README says how to handle `no-unstable-default-props` on a call that returns a string and a query derived from local data.
- `jsx-a11y/label-has-associated-control` finds label text 3 elements deep, as in `label > span > strong`.
- `baukit/no-error-message-text` names the form for a worker protocol: send an error code and map it on the page. `baukit/no-discarded-error` says what counts as handling: a message chosen from the caught error, or a telemetry report.
- `baukit-format` and `baukit-lint-audit` read paths from the directory they run in, so `pnpm exec baukit-format --write src/a.ts` works inside an app.
- `baukit-lint-audit` reports a package whose ESLint config does not load, such as a workspace that was never installed, as a finding on its files instead of stopping.
- `baukit/no-partial-fake` names the form for a value the server may send that the type does not list: JSON through the app's parser, or a wider type. `baukit/no-deferred-set-state` names the form for a resource StrictMode would dispose: create it in the effect and dispose it in that effect's cleanup.
- The README says how to format without a `prettier` binary in the app, what replaces ESLint's removed `unix` formatter, and which form `playwright/missing-playwright-await` cannot follow.
- Breaking: `base` and `react` are no longer exported, because they carry none of the new rules. Replace them with `webApp`, `mobileApp` or `library` and pass `{ root: import.meta.dirname }`.
- The factories give service worker globals to `sw.js`, `*service-worker.js` and `*pwa-worker.js`, Jest globals to `jest.setup.*`, Maestro globals to `.maestro/**/*.js`, and browser globals to `*.browser.{js,mjs}` Playwright scripts.
- `mobileApp` allows raw colors in `src/theme/tokens.ts` by default.
- `baukit-lint-audit` says how to fix a TypeScript file no tsconfig includes. The README shows how to skip a vendored bundle.
- `baukit/no-hook-result-prop` needs type information and reports only hooks whose result has a method, such as a query or a form. A prop typed as a theme, a style sheet or a scalar a hook returns is fine. `baukit/no-partial-fake` names the cast-free forms: a validator that takes `unknown` for a value that is invalid on purpose, `Reflect.set` or `Reflect.deleteProperty` for a global, and `vi.spyOn` or `jest.spyOn` for a method. `baukit/typed-error-code` compares only code-like messages and skips `Object.assign(new Error(code), { code })`.
- `@baukit/ui-tokens/no-raw-color` in `webApp` and `mobileApp` skips tests, so a test may hold color values as data.
- Breaking only for apps with domain code: `webApp` and `mobileApp` reject imports of React, React Native, Expo, Dexie, `@baukit/api-runtime` and HTTP clients such as `axios`, `ky` and `openapi-fetch` in `**/src/domain/**` and `**/packages/*domain*/**`, type-only imports and subpaths included. The same files may not use the globals `fetch`, `window`, `document`, `localStorage` and `sessionStorage`. An app without such a directory changes nothing. `baukit-lint-audit` reports an app that turns these rules off or weakens them for some of its domain files.
- Breaking: `baukit-lint-audit` fails when the root of an app does not render `AppErrorBoundary` from `@baukit/telemetry-web` or `@baukit/telemetry-native`.
- New `baukit` plugin with rules about lost errors, stuck loads, React state, types and dates. The factories turn them on. The README lists them.
- Breaking: five new `baukit` rules and two `playwright` rules apply to tests. Replace `as unknown as T` fakes with typed ones, or let the code under test ask for fewer fields. Parse JSON fixtures with `parseJson` from `@baukit/type-guards`. Render components instead of mocking `react`.
- Breaking: `webApp` and `mobileApp` turn on 4 more React rules, and `mobileApp` turns on 4 React Native rules. Give every `<button>` a `type`, put `key` before a spread, take `ref` as a prop instead of `forwardRef`, and write `boxShadow` instead of the `shadow*` and `elevation` styles. Read `process.env.EXPO_PUBLIC_X` without a type assertion, because Expo does not inline it otherwise.
- The factories turn on more rules from ESLint, typescript-eslint, `@eslint-react` and unicorn. Apps also get `no-unsafe-type-assertion`, and the `@tanstack/query` rules when they depend on React Query.
- New factories `webApp`, `mobileApp`, `extension` and `library` return the whole config of a package.
- New `tsconfig/strict.json` holds the strict compiler flags.
- New command `baukit-lint-audit` fails on tracked files without a lint config, with weaker rules or without the strict compiler flags.
- New export `@baukit/eslint-config/prettier` and new command `baukit-format`, which checks every tracked file prettier formats in an app.
- The eslint plugins and `@baukit/ui-tokens` are dependencies now, so a package on a factory does not install them itself.

### Minor Changes

- Release the coordinated baukit 0.41.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/ui-tokens@0.41.0

## 0.40.0

### Minor Changes

- Release the coordinated baukit 0.40.0 train.

## 0.39.0

### Minor Changes

- Release the coordinated baukit 0.39.0 train.

## 0.38.0

### Minor Changes

- Release the coordinated baukit 0.38.0 train.

## 0.37.0

- `base` sets `no-console` to `error` (OB-L9). The new `consoleSinkFiles` glob (`**/packages/telemetry-*/**`) turns it off for the telemetry packages, and `scripts` leaves it off.

### Minor Changes

- Release the coordinated baukit 0.37.0 train.

## 0.36.1

### Patch Changes

- Release the coordinated baukit 0.36.1 train.

## 0.36.0

### Minor Changes

- Release the coordinated baukit 0.36.0 train.

## 0.35.1

### Patch Changes

- Release the coordinated baukit 0.35.1 train.

## 0.35.0

### Minor Changes

- Release the coordinated baukit 0.35.0 train.

## 0.34.1

### Patch Changes

- Release the coordinated baukit 0.34.1 train.

## 0.34.0

### Minor Changes

- Release the coordinated baukit 0.34.0 train.

## 0.33.0

### Minor Changes

- Release the coordinated baukit 0.33.0 train.

## 0.32.0

### Minor Changes

- Release the coordinated baukit 0.32.0 train.

## 0.31.0

### Minor Changes

- Release the coordinated baukit 0.31.0 train.

## 0.30.6

### Patch Changes

- Release the coordinated baukit 0.30.6 train.

## 0.30.5

### Patch Changes

- Release the coordinated baukit 0.30.5 train.

## 0.30.4

### Patch Changes

- Release the coordinated baukit 0.30.4 train.

## 0.30.3

### Patch Changes

- Release the coordinated baukit 0.30.3 train.

## 0.30.2

### Patch Changes

- Release the coordinated baukit 0.30.2 train.

## 0.30.1

### Patch Changes

- Release the coordinated baukit 0.30.1 train.

## 0.30.0

### Minor Changes

- Release the coordinated baukit 0.30.0 train.

## 0.29.0

### Minor Changes

- Release the coordinated baukit 0.29.0 train.

## 0.28.8

### Patch Changes

- Release the coordinated baukit 0.28.8 train.

## 0.28.7

### Patch Changes

- Release the coordinated baukit 0.28.7 train.

## 0.28.6

### Patch Changes

- Release the coordinated baukit 0.28.6 train.

## 0.28.5

### Patch Changes

- Release the coordinated baukit 0.28.5 train.

## 0.28.4

### Patch Changes

- Release the coordinated baukit 0.28.4 train.

## 0.28.3

### Patch Changes

- Release the coordinated baukit 0.28.3 train.

## 0.28.2

### Patch Changes

- Release the coordinated baukit 0.28.2 train.

## 0.28.1

### Patch Changes

- Release the coordinated baukit 0.28.1 train.

## 0.28.0

### Minor Changes

- Release the coordinated baukit 0.28.0 train.

## 0.27.4

### Patch Changes

- Release the coordinated baukit 0.27.4 train.

## 0.27.3

### Patch Changes

- Release the coordinated baukit 0.27.3 train.

## 0.27.2

### Patch Changes

- Release the coordinated baukit 0.27.2 train.

## 0.27.1

### Patch Changes

- Release the coordinated baukit 0.27.1 train.

## 0.27.0

### Minor Changes

- Release the coordinated baukit 0.27.0 train.

## 0.26.7

### Patch Changes

- Release the coordinated baukit 0.26.7 train.

## 0.26.6

### Patch Changes

- Release the coordinated baukit 0.26.6 train.

## 0.26.5

### Patch Changes

- Release the coordinated baukit 0.26.5 train.

## 0.26.4

### Patch Changes

- Release the coordinated baukit 0.26.4 train.

## 0.26.3

### Patch Changes

- Release the coordinated baukit 0.26.3 train.

## 0.26.2

### Patch Changes

- Release the coordinated baukit 0.26.2 train.

## 0.26.1

### Patch Changes

- Release the coordinated baukit 0.26.1 train.

## 0.26.0

### Minor Changes

- Release the coordinated baukit 0.26.0 train.

## 0.25.2

### Patch Changes

- Release the coordinated baukit 0.25.2 train.

## 0.25.1

### Patch Changes

- Release the coordinated baukit 0.25.1 train.

## 0.25.0

### Minor Changes

- Release the coordinated baukit 0.25.0 train.

## 0.24.0

### Minor Changes

- Release the coordinated baukit 0.24.0 train.

## 0.23.0

### Minor Changes

- Release the coordinated baukit 0.23.0 train.

## 0.22.0

### Minor Changes

- Release the coordinated baukit 0.22.0 train.

## 0.21.0

### Minor Changes

- Release the coordinated baukit 0.21.0 train.

## 0.20.0

### Minor Changes

- Release the coordinated baukit 0.20.0 train.

## 0.19.2

### Patch Changes

- Release the coordinated baukit 0.19.2 train.

## 0.19.1

### Patch Changes

- Release the coordinated baukit 0.19.1 train.

## 0.19.0

- Add the shared ESLint flat configs `base`, `react`, `reactWeb` and `scripts`.

### Minor Changes

- Release the coordinated baukit 0.19.0 train.
