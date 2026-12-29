# `@baukit/pwa-web`

`@baukit/pwa-web` decides which caching strategy a PWA service worker should apply to a request.
The decision is a pure function over the request's method, URL, mode, and destination. The parts
for the worker read no `self`, `caches`, `clients`, or `location`, so every branch is unit-testable in
plain Node. Only `reportLoadedFiles` runs in the page and uses its globals.

Products own the cache rules, the cache names and the offline fallback copy. This package owns the
classification, the strategy execution around whatever cache the product supplies, and the
[files of a build](#updates-and-open-tabs) while a tab can still ask for them.

## Classifying a request

```ts
import { CACHE_STRATEGIES, decideCacheStrategy } from '@baukit/pwa-web';

decideCacheStrategy(
  { url: '/api/v1/sync/pull?since=12', method: 'GET' },
  { appOrigin: 'https://app.example.com', neverCachedPathPrefixes: ['/api/v1/sync'] },
);
// 'network-only'
```

The rules run in this order:

1. A request to an origin other than `appOrigin` and `cachedOrigins`, and any method but GET, is
   `browser`: the worker does not answer, and the browser sends the request itself.
2. A path under `/auth/session/` (`ALWAYS_NETWORK_ONLY_PATH_PREFIXES`), a request with an
   `Authorization` header (pass `headers`, as a service worker `Request` does), and a path under any
   `neverCachedPathPrefixes` entry are `network-only`. Options cannot override the first two. The
   configurable list is empty by default. A sync endpoint belongs there: replaying a stale delta
   corrupts the local database.
3. A path in `storedPaths` on `appOrigin`, without a query or a fragment, is `network-first`.
4. A navigation (`mode === 'navigate'`) is `network-first`, with `navigationFallback` and
   `navigationTimeoutFallback` as its only cached copies. Without either, and under `apiPathPrefixes`, it
   is `browser`.
5. A path under any `apiPathPrefixes` entry (default `['/api']`) gets `apiStrategy`, default `browser`.
6. A request whose destination, file extension, or path prefix marks it static gets `staticStrategy`,
   default `cache-first`.
7. Everything else gets `defaultStrategy`, default `browser`.

In rules 5 and 7 an address with a query is `browser` when the strategy would store the answer.
Static files keep their query, because it is often a version.

Prefix matching is segment-aware: `/api` matches `/api` and `/api/v1/me` but not `/apiary`.
Extension matching reads the last path segment only, so `/v1.2/plans` is not a static asset.
Rules 5 to 7 treat an origin in `cachedOrigins` like the app. Do not name one that serves signed
addresses.

### Options

| Option                      | Default                                          | Purpose                                                         |
| --------------------------- | ------------------------------------------------ | --------------------------------------------------------------- |
| `appOrigin`                 | required                                         | Base for relative URLs and the same-origin test                 |
| `cachedOrigins`             | `[]`                                             | Other origins whose requests the worker answers                 |
| `neverCachedPathPrefixes`   | `[]`                                             | Paths that must always hit the network, such as a sync endpoint |
| `storedPaths`               | `[]`                                             | Exact paths of the app that work offline                        |
| `navigationFallback`        | unset                                            | Stored page for a navigation when the network fails             |
| `navigationTimeoutFallback` | unset                                            | Stored page for a navigation when the network is slow           |
| `apiPathPrefixes`           | `['/api']`                                       | Paths treated as API reads                                      |
| `staticPathPrefixes`        | `[]`                                             | Extensionless static paths, such as `/_expo/static/`            |
| `staticDestinations`        | audio, font, image, script, style, video, worker | `Request.destination` values that mean static                   |
| `staticExtensions`          | common web asset extensions                      | File extensions that mean static                                |
| `apiStrategy`               | `browser`                                        | Strategy for API reads                                          |
| `staticStrategy`            | `cache-first`                                    | Strategy for static assets                                      |
| `defaultStrategy`           | `browser`                                        | Strategy for everything else but navigations                    |

`createCacheStrategyDecider(options)` binds the options once and returns a function of the
request, which is what an install-time asset scan wants.

### What the cache may hold

An address can hold a secret, such as the code of a sign-in return or of `/invite/CODE`. So the
listener never stores a navigation under its own address, and it does not look for an old entry there
either. For every other strategy it stores no answer that

- says `no-store` or `private` in `Cache-Control`,
- was redirected (`redirected` or the type `opaqueredirect`), because it belongs to another address,
- is `opaque`, because the worker cannot read its headers. Put `crossorigin` on an element that loads
  a file from an origin in `cachedOrigins`.

`isCacheable` can refuse more answers, never allow one of these. Do not check `Cache-Control` there or in
`putCache`: the listener has done it, and your check would also refuse the paths in `storedPaths`.

`storedPaths` is the exception for files and pages that the app needs offline, such as
`/runtime-config.json`, which the web image serves with `no-store`. The listener stores them also with
`no-store` or `private`, and every later visit replaces the stored copy. List only answers that are the same for everybody who uses the browser. An
entry is one exact path, not a prefix, and an address with a query or a fragment does not match.
Rule 2 comes first, so a listed path under `neverCachedPathPrefixes` is not stored.

### The navigation fallback

A navigation gets `navigationFallback` when the network fails. When the network has not answered after
`networkTimeoutMs`, it gets `navigationTimeoutFallback`. Without that option, or when that page is not
stored, it waits for the network. A path in `storedPaths` gets its own stored copy first in both cases.

A single-page app sets both options to its start page. Otherwise its pages wait without a limit on a
slow network. An app whose fallback is an offline notice sets only `navigationFallback`, so nobody who is
online sees the notice. Put a page that a server answers with its own content under
`neverCachedPathPrefixes`, where no fallback applies.

Store the fallback in the `install` handler. `matchCache` gets the path as you wrote it, so
`caches.match` finds it without an entry in `storedPaths`. The stored shell stays as it is until a new
version of `sw.js` installs and stores it again. To refresh it on every visit of the start page
instead, name `'/'` in both fallbacks and in `storedPaths`, so all mean the same entry.

## Running the strategy

`createFetchListener` returns the listener for the worker's `fetch` event. It executes the chosen
strategy through ports the product provides and calls `event.respondWith` itself. It never constructs
a `Cache` or calls the global `fetch`, so the same listener runs under Vitest with plain objects.

```js
// public/sw.js
import { createFetchListener } from '/pwa-web.js';

const STATIC_CACHE = 'app-static-v1';
const SHELL_CACHE = 'app-shell-v1';

const fetchListener = createFetchListener({
  appOrigin: self.location.origin,
  neverCachedPathPrefixes: ['/api/v1/sync'],
  navigationFallback: '/index.html',
  navigationTimeoutFallback: '/index.html',
  storedPaths: ['/runtime-config.json'],
  staticPathPrefixes: ['/_expo/static/'],
  ports: {
    fetch: (request, init) => fetch(request, init),
    matchCache: (request) => caches.match(request),
    putCache: async (strategy, request, response) => {
      const name = strategy === 'cache-first' ? STATIC_CACHE : SHELL_CACHE;
      const cache = await caches.open(name);
      await cache.put(request, response);
    },
    isCacheable: (response) => response.ok && response.type !== 'error',
    cloneResponse: (response) => response.clone(),
  },
  onRevalidateError: () => {
    // A background refresh failure must not surface to the page.
  },
});

self.addEventListener('fetch', fetchListener);
```

For a request with the strategy `browser` the listener does not call `respondWith`, so the browser
sends it itself, as if the page had no worker. That holds for every method but GET. A worker that fetches such a request again
changes it: a browser posts a CSP violation report in `no-cors` mode, and a new `Request` in that mode
[drops the content type](https://fetch.spec.whatwg.org/#dom-request) `application/csp-report`, which
the server then answers with 415.

A worker with rules of its own for some requests calls the listener for the rest:

```js
self.addEventListener('fetch', (event) => {
  if (new URL(event.request.url).pathname === '/live') return;
  fetchListener(event);
});
```

Pass the `FetchEvent` itself. The listener also calls `event.waitUntil`, so the browser keeps the worker
alive until a late answer is stored. An object of your own needs `request`, `respondWith` and `waitUntil`.

Behavior per strategy:

- `browser` leaves the request to the browser and its HTTP cache.
- `network-only` fetches with `cache: 'no-store'` and neither reads nor writes the cache.
- `cache-first` returns a hit, otherwise fetches and stores the answer.
- `network-first` fetches and stores the answer. When the fetch throws, or is still pending after
  `networkTimeoutMs` (default 4,000 ms, `false` disables it), it serves the cached copy, or
  the fallback of a navigation. A late response still updates the cache, also when the page already has its
  copy, and a late failure goes to `onRevalidateError`. With nothing cached it waits for the network or rethrows its error.
- `stale-while-revalidate` returns the cached response and refreshes in the background. On a
  miss it awaits the network. A background failure goes to `onRevalidateError`.

When `putCache` rejects, for example because the storage quota is used up, the page still gets the
network response, and the error goes to `onRevalidateError`. When two requests for one URL overlap,
the response of the later request stays in the cache, whichever arrives last.

`putCache` receives the strategy that produced the response, which is how the snippet above
routes static assets and shell responses into different caches.

## Use the worker artifact

`@baukit/pwa-web/worker` resolves to a bundled classic script. It has no imports and assigns the
public API to `globalThis.BaukitPwa`. A build script can copy it without parsing or rewriting
package source:

```js
import { copyFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';

const source = fileURLToPath(import.meta.resolve('@baukit/pwa-web/worker'));
await copyFile(source, 'public/baukit-pwa-worker.js');
```

Load the copy before product worker code:

```js
// public/sw.js
importScripts('/baukit-pwa-worker.js');

const fetchListener = globalThis.BaukitPwa.createFetchListener({
  // Product cache policy and ports go here.
});

self.addEventListener('fetch', fetchListener);
```

Register `sw.js` as a normal classic service worker:

```js
if ('serviceWorker' in navigator) {
  await navigator.serviceWorker.register('/sw.js');
}
```

The IIFE format is deliberate. Vite copies its `public/` directory into `dist/`, and Expo web does
the same during static export. Both paths can copy this artifact byte for byte. Neither path needs
bare module imports in a browser, module-worker registration, or package-specific bundler setup.
The packed npm tarball test loads the artifact with no `window`, `document`, or `self` global.

### Migrate a source-rewriting build

Replace code that reads `dist/cache-strategy.js`, removes imports or exports, and concatenates files
with one copy from `@baukit/pwa-web/worker`. Keep the product-owned `sw.js` and its cache policy.
Imports from `@baukit/pwa-web` and CommonJS `require('@baukit/pwa-web')` remain supported.

## Cache cleanup

Products decide which exact cache names belong to an old version or identity. `cleanupCaches`
provides the list-and-delete operation and returns counts without returning or logging cache names.
`createBuildCache` already does this for the caches of a build. A worker that names its caches by hand
uses this activate handler, which removes old application cache versions while preserving the current
version and caches owned by other code. It must not call `skipWaiting` either:

```js
const CURRENT_APP_CACHE = 'notes-app-v4';

self.addEventListener('activate', (event) => {
  event.waitUntil(
    globalThis.BaukitPwa.cleanupCaches({
      ports: {
        listCacheNames: () => caches.keys(),
        deleteCache: (name) => caches.delete(name),
      },
      shouldDelete: (name) => name.startsWith('notes-app-') && name !== CURRENT_APP_CACHE,
    }),
  );
});
```

Private caches need a product-owned, opaque partition key. On an identity change, delete the exact
previous partition before exposing the new identity's data. On logout, delete every private cache
for the outgoing partition. Do not put access tokens, email addresses, or raw identity-provider
subjects in cache names.

```ts
import { cleanupCaches } from '@baukit/pwa-web';

await cleanupCaches({
  ports: {
    listCacheNames: () => caches.keys(),
    deleteCache: (name) => caches.delete(name),
  },
  shouldDelete: (name) => name === `notes-private-${outgoingPartitionKey}`,
});
```

`cleanupCaches` selects all names before starting deletes, then runs the deletes together. It counts
a cache as deleted only when `CacheStorage.delete` resolves to `true`. A list, predicate, or delete
failure rejects the operation. Some deletes may already have completed when another delete rejects,
so retry cleanup before completing logout or an identity switch.

### Delete what an earlier worker stored

Up to 0.51.4 the worker stored navigations and API answers under their full address, so sign-in codes,
invitation codes and private answers can lie in the caches of your users. The new worker no longer
serves an old page entry, but it does not delete one, and `cleanupCaches` deletes whole caches by name.
So change every cache name that `putCache` writes to, and delete the old names in the `activate`
handler above. With the snippets on this page that means `app-static-v2`, `app-shell-v2` and

```js
const CURRENT_CACHES = ['app-static-v2', 'app-shell-v2'];
// in cleanupCaches:
shouldDelete: (name) => name.startsWith('app-') && !CURRENT_CACHES.includes(name),
```

A cache that keeps its name keeps its old entries.

## Updates and open tabs

A tab that was open before a deployment asks for its lazy chunks later, by names that the server no
longer has. `createBuildCache` stores all files of a build when the worker installs, so every tab gets
the chunks of its own build:

```js
// public/sw.js
importScripts('/baukit-pwa-worker.js');

const build = globalThis.BaukitPwa.createBuildCache({
  namePrefix: 'notes-build-',
  build: globalThis.BaukitPwaBuild,
  pages: ['/index.html'],
  ports: {
    fetch: (address, init) => fetch(address, init),
    matchCache: (address) => caches.match(address),
    storeFile: async (name, address, response) => (await caches.open(name)).put(address, response),
    listCacheNames: () => caches.keys(),
    deleteCache: (name) => caches.delete(name),
    claimPages: () => self.clients.claim(),
  },
});

self.addEventListener('install', build.onInstall);
self.addEventListener('activate', build.onActivate);
```

In the options of the fetch listener, let `putCache` write to `build.name` and `matchCache` call
`caches.match`, which looks into the caches of all builds.

- `onInstall` stores `build.files` and `pages` in the cache `namePrefix` + `build.id`. It copies a file that
  another cache has, so an update loads only the changed files. When a file is missing, or the server answers
  it with an HTML page, the install fails. The old worker then stays, and the browser tries again at its next check.
  Every address in `pages` must answer directly: a redirect from `/index.html` to `/` makes every install fail.
- `onActivate` deletes every other cache whose name starts with `namePrefix`, then claims the pages. Give
  caches that must outlive a build another name.

Do not call `skipWaiting`. A new worker waits until no page uses the one before it, and until then the old caches
stay, also those of several builds. With `skipWaiting` the new worker deletes them under the open tabs. The
app updates without it: a navigation asks the network first, so the next page load gets the new build.
Only changes to the worker itself and to the offline page wait until the tabs are closed.

`BaukitPwaBuild` is `{ id, files }`. `files` holds the paths of all scripts and stylesheets with a hash in their
name, and `id` changes with them and with the start page. In a generated product `scripts/build-sw.mjs`
writes it into the first line of the built `sw.js`. Then every build changes that file, which is how the browser
notices an update. The development server has no such line, so register the worker only in production builds.
A file in `pages` that changes while the start page and the scripts stay the same waits for the next build.

The first visit loads all scripts of the app in the background. Leave a large script out of `files` when few
people need it, and it stays a file that an old tab can lose.

## Files of the first visit

An `activate` handler often calls `clients.claim()`, so that the worker takes over the pages that are
already open. Chromium leaves out a page whose answer arrives after that call. On a slow first visit
the page then has no controller until the next navigation, and no error says so. The files it loads
bypass the worker and are not stored, so they can be missing offline.

Call `reportLoadedFiles` once when the page starts. As soon as a worker is active, it tells the worker
which files the page loaded, also those from before the call. Without a registered worker it does
nothing:

```js
import { reportLoadedFiles } from '@baukit/pwa-web';

reportLoadedFiles();
```

A page without a bundler loads the worker artifact with a `script` element and calls
`BaukitPwa.reportLoadedFiles()`. The function returns another one that ends the reports.

The worker answers with `createLoadedFilesListener`. It takes the options of `createFetchListener`, so
both store the same files in the same caches:

```js
const options = {
  appOrigin: self.location.origin,
  // The other options and the ports of the fetch listener.
};

self.addEventListener('fetch', createFetchListener(options));
self.addEventListener(
  'message',
  createLoadedFilesListener({
    ...options,
    newRequest: (address) => new Request(address),
    claimPages: () => self.clients.claim(),
  }),
);
```

For each report the listener claims the open pages, fetches the files that `matchCache` does not find
and gives them to `putCache`. A failure goes to `onRevalidateError`. It ignores every other message, so
the worker can have more `message` listeners.

The listener does not trust the page. It stores only

- static files of `appOrigin` outside `apiPathPrefixes`, and the paths in `storedPaths`,
- whose address has no query, fragment or user name, because such a part can hold a token,
- whose answer passes the rules of [What the cache may hold](#what-the-cache-may-hold).

It ignores a message with more than 250 addresses or with one over 2,048 characters. The page splits
longer lists. Two kinds of files wait for a later visit, when the worker sees their requests. One is a
static file with a query. The other is an answer to `fetch` that the page did not read to its end,
because Chromium then reports no loaded file.

A report never names the page itself. Without a network the page opens from `navigationFallback`, which
the `install` handler stores. Without that option the stored files do not help.

The worker knows only the address of a file, not the `integrity` attribute of its element. The browser
still checks that attribute when the page gets the stored file.

## What this package does not do

It does not register the service worker, list the files of a build, choose cache names, define routes,
create a web manifest or icons, prompt for updates, choose an offline route, or derive identity
partition keys. Those depend on the product's build output, privacy model, and copy. Baukit's CLI
still requires the web capability for PWA use. Publishing this artifact does not add PWA generation
to Expo web projects.
