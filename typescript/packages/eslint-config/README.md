# `@baukit/eslint-config`

Shared ESLint flat configs and compiler flags for Baukit packages and products.

```js
import { mobileApp } from '@baukit/eslint-config';

export default mobileApp({ root: import.meta.dirname, tokenFiles: ['src/theme/tokens.ts'] });
```

| Factory     | For                               | Adds to the shared rules                                  |
| ----------- | --------------------------------- | --------------------------------------------------------- |
| `webApp`    | React apps on Vite                | jsx-a11y, react-refresh, `@baukit/ui-tokens/no-raw-color` |
| `mobileApp` | Expo apps                         | react-native-a11y, `@baukit/ui-tokens/no-raw-color`       |
| `extension` | Browser extensions                | jsx-a11y                                                  |
| `library`   | Packages and tools without an app | nothing                                                   |

A factory covers sources, tests, e2e specs, scripts and config files, so lint with
`eslint . --max-warnings=0`. It ignores build output, `generated/` directories and what the
`.gitignore` in `root` lists. Types come from the nearest `tsconfig.json` unless `tsconfigs` names
others.

Every TypeScript file needs a tsconfig that includes it, config files and Expo plugins too, or the parser
fails on it. The web template lists `"include": ["src", "csp", "*.config.ts"]` and the mobile template
names `app.config.ts`. Add `vitest.config.ts`, `plugins/**/*.ts` or another directory the same way. The
factories do not use `allowDefaultProject`: it rejects a file a tsconfig also includes, and it takes no `**`.

Plain JavaScript gets the globals of where it runs:

| Files                                                        | Globals                                       |
| ------------------------------------------------------------ | --------------------------------------------- |
| `public/**`, `**/*.browser.{js,mjs}`                         | browser; `browserFiles` replaces this list    |
| `**/sw.{js,mjs}`, `**/*service-worker.*`, `**/*pwa-worker.*` | service worker                                |
| `**/jest.setup.{js,cjs,mjs}`                                 | Jest                                          |
| `**/.maestro/**/*.js`                                        | Maestro's `http`, `json`, `maestro`, `output` |
| other `*.js`, `*.mjs`, `*.cjs`                               | Node                                          |

A Maestro script names the flow `env` values it reads in a `/* global NAME */` comment.

To skip a vendored bundle, add an ignore after the factory and mark the file `@generated` in its first 5
lines, or keep it out of git and copy it from `node_modules` at build time. Do not ignore all of
`public/`, which holds the service worker.

```js
export default [...webApp({ root: import.meta.dirname }), { ignores: ['public/pdfjs/**'] }];
```

Extend the compiler flags in `tsconfig.json`:

```json
{ "extends": "@baukit/eslint-config/tsconfig/strict.json" }
```

## Baukit rules

The factories turn on the rules of the `baukit` plugin for production TypeScript. Each message names
the helper to use instead.

| Rule                               | Reports                                                                   | Use instead                                     |
| ---------------------------------- | ------------------------------------------------------------------------- | ----------------------------------------------- |
| `baukit/no-deferred-set-state`     | a state update that an effect puts in a microtask                         | `useAsyncData`, `useSyncExternalStore`          |
| `baukit/no-discarded-error`        | a `catch` that sets state or does nothing, without the error              | `useAsyncData`, `ignoreFailure`                 |
| `baukit/no-error-message-text`     | `error.message` as a text for users, in apps only                         | error codes, `hasErrorCode`                     |
| `baukit/no-hook-result-prop`       | a prop typed `ReturnType<typeof useX>` when it has a method               | the fields the component uses                   |
| `baukit/no-implicit-locale-format` | `.toLocale*String()` without a locale or hardcoded `en-US`/`en-GB` `Intl` | pass the active locale (opt-in via `localized`) |
| `baukit/no-local-type-guard`       | a local copy of `isRecord`                                                | `@baukit/type-guards`                           |
| `baukit/no-number-fallback`        | `Number(x) \|\| y`, which replaces a 0                                    | parse, then check                               |
| `baukit/no-setter-bag`             | a type with 3 or more `Dispatch` fields                                   | `useReducer`, named functions                   |
| `baukit/no-sticky-rejection`       | `this.loading ??= load()` that keeps a failed load                        | `retryableOnce`                                 |
| `baukit/no-test-branch`            | `NODE_ENV === 'test'`                                                     | pass the dependency in                          |
| `baukit/no-text-instant-order`     | `a.created_at < b.created_at` between two strings                         | `compareInstants`                               |
| `baukit/no-unlocalized-copy`       | hardcoded user-visible JSX text or accessible copy props                  | translate via i18n (opt-in via `localized`)     |
| `baukit/no-updater-side-effect`    | a call with an unused result in a `useState` updater                      | move the call out                               |
| `baukit/no-utc-day`                | `created_at.slice(0, 10)`                                                 | `civilDateForInstant`                           |
| `baukit/prefer-async-action`       | `setBusy(true)` with `finally { setBusy(false) }`                         | `useAsyncAction`                                |
| `baukit/secure-store-accessible`   | a `SecureStore` write without `keychainAccessible`                        | `WHEN_UNLOCKED_THIS_DEVICE_ONLY`                |
| `baukit/stable-async-load`         | a load function that is new on every render                               | `useCallback`                                   |
| `baukit/typed-error-code`          | `new Error('some_code')` and `error.message === 'some_code'`              | `CodedError`, `hasErrorCode`                    |

`mobileApp` sets `baukit/no-utc-day` to `{ today: true }`. The rule then also reports
`new Date().toISOString().slice(0, 10)`, direct or through a variable, because a phone asks for the day
of its user: use `civilToday`. The other factories leave it out, since a dashboard over daily costs or a
release script means the UTC day.

`mobileApp` also turns on `baukit/no-cast-env`. It reports `(process.env as Env).EXPO_PUBLIC_X`, which Expo
does not inline. Write `process.env.EXPO_PUBLIC_X`.

`mobileApp` turns on three more rules for files that Metro bundles for a device, so not for `*.web.ts` and
`*.web.tsx`:

- `baukit/no-missing-hermes-api` reports a call to a JavaScript API that Hermes lacks. The code passes
  in Jest, because Node has the API, and throws on a device. Examples are `signal.throwIfAborted()`,
  `rows.toSorted()`, `Object.groupBy(...)`, iterator helpers such as `map.values().filter(...)`, and
  every `Intl` class except `Collator`, `DateTimeFormat` and `NumberFormat`. The rule accepts a file
  that tests for the API with `typeof Intl.PluralRules` or `'PluralRules' in Intl`, an optional call,
  and an `Intl` call in a `try` with a `catch`. The list matches the Hermes release in the Expo SDK of
  the mobile template. Compare it with that release's source when you change the SDK.
- `baukit/no-missing-device-crypto` reports the global `crypto`, which React Native lacks, and imports of
  `uuid` that need it, such as `v4` and `v7`. The Jest build of `uuid` uses Node's own crypto, so a test
  does not notice. Use `randomUUID` from `expo-crypto`. The rule accepts a file that tests for the global
  with `typeof crypto`, `'crypto' in globalThis` or `globalThis.crypto?.`, and the functions of `uuid`
  that need no random bytes, such as `v5` and `validate`. It also accepts a named import such as `v7` when
  every use is a call with `random` or `rng` written in its options, as in
  `v7({ random: getRandomBytes(16) })`. `uuid` then never needs the global.
- `baukit/secure-store-key` reports a key with a character other than letters, digits, `.`, `-` and `_`,
  because SecureStore throws on it. It follows string constants, also from another file, and reports
  `encodeURIComponent` in a key, which writes `%`. It checks calls to `expo-secure-store`, to
  `SecureStoragePort` and to methods declared in a file that imports `expo-secure-store`. It does not
  see a key that a function builds, or storage behind another port.
- `baukit/no-bare-router-back` reports `router.back()` of Expo Router, and `router.back` handed to a
  prop. After a deep link there is nothing to go back to, and the button does nothing. Use
  `useGoBack(parent)` from `@baukit/navigation/expo-router`. A function that asks `canGoBack` passes.
- `baukit/tabs-back-behavior` reports `Tabs` of Expo Router without `backBehavior`, because Back then
  opens the first tab from everywhere. A spread of props passes.
- `baukit/no-hidden-parameter-tab` reports `<Tabs.Screen name="library/[id]" options={{ href: null }} />`.
  All items share that tab, so Back does not return to the one before. Put the route into a `Stack`. The
  rule reads names written as a string in the layout, not names from a list.

A `library` gets the first three of these rules, down to `baukit/secure-store-key`, for the globs in
`deviceFiles`. Name every package that a mobile app loads:

```js
export default library({
  root: import.meta.dirname,
  deviceFiles: ['packages/shared/src/**/*.{ts,tsx}'],
});
```

`webApp` also turns on `baukit/no-reloading-link`. It reports an `<a>` with an `href` to a page of the same
app and no `onClick`, because the browser then loads the whole document again and the app loses its state.
Use the router's link. Links to `/api/`, to files, with `download` or with a `target` are fine. A page
outside the app, such as a static callback page, gets
`{/* eslint-disable-next-line baukit/no-reloading-link -- reason */}`.

### Rules for tests

These apply to `*.test.*` and `*.spec.*` files and to everything under `e2e/`. Callbacks that run in the
browser, such as `page.evaluate`, may cast `window`.

| Rule                          | Reports                                         | Use instead                                  |
| ----------------------------- | ----------------------------------------------- | -------------------------------------------- |
| `baukit/no-catch-only-expect` | an `expect` that only runs when the code throws | `expect(...).toThrow`, `expect(...).rejects` |
| `baukit/no-empty-expect`      | `expect(x)` without a matcher                   | a matcher                                    |
| `baukit/no-partial-fake`      | `as unknown as T`                               | a typed fake, or a narrower parameter type   |
| `baukit/no-react-mock`        | a mock of `react`                               | Testing Library                              |
| `baukit/no-unchecked-fixture` | `JSON.parse(...) as T`                          | `parseJson`                                  |

Playwright specs and `e2e/` also get `missing-playwright-await` and `prefer-web-first-assertions` of
`eslint-plugin-playwright`.

`missing-playwright-await` follows a `waitFor*` promise through variables, ternaries, arrays and
`Promise.all`, but not into an object property. A helper that starts `page.waitForResponse` before a
click and returns the pending promise in an object is reported. Await the promise in that helper
after the click and return the settled `Response`, or return the promise itself.

## Rules from ESLint and its plugins

`adopted-rules.js` lists single rules and never a preset, so a plugin update adds no rule. They apply
to production TypeScript.

| Rules                                                                                                                                                                                    | For                                                         |
| ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------- |
| `eqeqeq`, `no-nested-ternary`, `no-param-reassign`, `preserve-caught-error`                                                                                                              | every package                                               |
| `consistent-type-exports`, `consistent-type-imports`, `no-import-type-side-effects`, `prefer-readonly`, `require-array-sort-compare`, `switch-exhaustiveness-check` of typescript-eslint | every package                                               |
| `no-missing-key`, `no-unstable-context-value`, `no-unstable-default-props` of `@eslint-react`                                                                                            | every package                                               |
| `no-await-in-promise-methods`, `no-thenable` of unicorn                                                                                                                                  | every package                                               |
| `@typescript-eslint/no-unsafe-type-assertion`                                                                                                                                            | apps, because a generic library asserts its type parameters |
| all 8 rules of `@tanstack/query`                                                                                                                                                         | apps with `@tanstack/react-query` in `dependencies`         |
| `dom-no-missing-button-type`, `jsx-no-key-after-spread`, `no-forward-ref` of `@eslint-react`, `react-hooks/no-deriving-state-in-effects`                                                 | `webApp` and `mobileApp`                                    |
| `no-deep-imports`, `platform-colors` of `@react-native`, `expo/prefer-box-shadow` outside `tokenFiles`                                                                                   | `mobileApp`                                                 |

`no-unstable-default-props` cannot see that a call returns a string, so `today = localDate()` in a
props pattern is reported. Make the prop optional and default it in the body:
`const day = today ?? localDate();`.

`@tanstack/query/exhaustive-deps` wants every value the query function reads in the query key. An
injected API client never changes the result, so name its type, or the variable, in
`stableQueryDeps`. The factory passes it as the rule's upstream `allowlist`, and the audit accepts it:

```js
export default webApp({ root: import.meta.dirname, stableQueryDeps: { types: ['ApiClient'] } });
```

A query derived from local data, such as a summary computed from thousands of entries, does not
belong in React Query. Compute it with `useMemo`, or key it on a version of the data, such as a
revision number, instead of on the data itself.

### TanStack Router file routes

A TanStack Router file route exports `Route = createFileRoute(...)` next to its component, and a
loader or `beforeLoad` redirects with `throw redirect(...)` or `throw notFound()`. Name the route
files in `tanstackRouteFiles`:

```js
export default webApp({ root: import.meta.dirname, tanstackRouteFiles: ['src/routes/**/*.tsx'] });
```

On those files `react-refresh/only-export-components` also accepts an export named `Route`, and
`@typescript-eslint/only-throw-error` accepts the `Redirect` and `NotFoundError` types of
`@tanstack/router-core`. The audit accepts exactly these options. A file that allows another export
name or another thrown type still fails.

### Domain layer

`webApp` and `mobileApp` apply two more rules to `**/src/domain/**` and `**/packages/*domain*/**`,
tests included. `no-restricted-imports` rejects `react`, `react-*`, `@tanstack/react-*`,
`@react-native/*`, `@react-native-*/*`, `expo`, `expo-*`, `@expo/*`, `dexie`,
`@baukit/data-contracts-dexie`, `@baukit/api-runtime`, `axios`, `ky`, `got`, `ofetch`,
`openapi-fetch`, `node-fetch`, `cross-fetch` and `undici`, with their subpaths. A type-only import
counts too, because a domain type built on `ReactNode` still ties the domain to React.
`no-restricted-globals` rejects `fetch`, `window`, `document`, `localStorage` and `sessionStorage`; a
local variable with one of these names is fine. Pass the domain plain data, or a port that an
adapter implements.

## `baukit-lint-audit`

`baukit-lint-audit [PATH...]` asks ESLint for the effective config of every TypeScript and
JavaScript file that Git does not ignore, also before `git add`, and exits with 1 when

- no config covers the file, or the config ignores it and its first 5 lines lack `@generated`,
- a rule is missing, weaker or has weaker options than in the factory for the package, called with
  the `tokenFiles`, `stableQueryDeps` and `tanstackRouteFiles` the package's config passed,
- no tsconfig includes a TypeScript file, or one that does lacks a flag of `strict.json`,
- no package script runs `eslint . --max-warnings=0`.

Files outside every package, such as `scripts/*.mjs` at the repository root, have no lint script. The
audit lints them itself. It loads every package's config. A package whose config does not load, such
as a workspace that was never installed, shows up as `cannot load its ESLint config` on each of its
files. Run `pnpm install` there and audit again.

## `baukit-format`

`baukit-format [--write] [PATH...]` compares files, also before `git add`, with prettier's output for
the config in `@baukit/eslint-config/prettier` and exits with 1 when one differs. `--write` rewrites
them. It covers

- every file type prettier formats in a package below the repository root,
- TypeScript and JavaScript files outside the packages.

It skips files Git ignores and the directories lint ignores (`dist/`, `coverage/`, `generated/`,
`.expo/`, `.turbo/`, `.stryker-tmp/`, `playwright-report/`, `blob-report/`, `test-results/`), so generated
JSON that cannot hold a comment keeps its generator's layout. It also skips `pnpm-lock.yaml`,
`privacy-manifest.json` and files with `@generated` in their first 5 lines,
and ignores `.prettierignore` and other prettier configs. Both commands read each `PATH` from the
directory they run in and check the whole repository without one. For editors, set this in `package.json`:

```json
{ "prettier": "@baukit/eslint-config/prettier" }
```

The app gets no `prettier` binary of its own, because pnpm links only the bins of direct
dependencies. Format from the command line with `pnpm exec baukit-format --write [PATH...]`, which
runs the prettier this package depends on. An editor extension that loads prettier from the
project needs `prettier` as a devDependency of the app, pinned to the version in this package's
`dependencies`.

ESLint 10 has no `unix` formatter, and no template script uses one. For one finding per line, run
`eslint . -f json` and read `filePath`, `line` and `ruleId` from the output.

## Exports

| Export                                                      | What it is                                                                                                              |
| ----------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| `scripts(options)`                                          | Plain JavaScript without type information. `globals` defaults to Node's.                                                |
| `reactWeb(options)`, from `@baukit/eslint-config/react-web` | `eslint-plugin-jsx-a11y` recommended for `domFiles`, label text up to 3 levels deep, `tabIndex={0}` on `role="region"`. |
| `baseRules`, `testRelaxedRules`                             | The rule records the factories add.                                                                                     |
| `sourceFiles`, `testFiles`, `scriptFiles`                   | The default globs.                                                                                                      |
| `consoleSinkFiles`                                          | The telemetry package globs where `no-console` is off.                                                                  |

- The factories start from `@eslint/js` recommended, typescript-eslint `strictTypeChecked` and
  `stylisticTypeChecked`, and the Baukit limits: 80 lines per function, 500 lines per file,
  depth 4, 4 parameters, complexity 15, no object literal type assertions,
  `strict-boolean-expressions` and explicit module boundary types. Test files (`*.test.ts(x)`,
  `__tests__/`) drop the function, file and parameter limits.
- `reactWeb` from `@baukit/eslint-config/react-web` adds React hooks and `eslint-plugin-jsx-a11y`
  recommended for `domFiles`, for a library with a few DOM files.
- `scripts` lints plain JavaScript without type information and with Node globals. It keeps the
  `baseRules` limits that are not typescript-eslint rules.
- The factories set `no-console` to `error`: app code reports through the telemetry packages, not the
  console (OB-L9). Files matching `consoleSinkFiles` (`**/packages/telemetry-*/**`) are exempt, and
  `scripts` allows the console because command-line tools print.
- The factories and `scripts` also require a rule name and a `-- reason` on every `eslint-disable`, and
  report unused disable directives as errors.

`baukit check lints` requires every `eslint.config.{js,mjs,ts}` in a product to import this package,
and `baukit check suppressions` rejects a rule set to `off` or `warn` outside it. See
[`lint/README.md`](../../../lint/README.md) and the [frontend guide](../../../docs/guide/frontend.md).
