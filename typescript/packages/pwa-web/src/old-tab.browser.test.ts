import { readFile } from 'node:fs/promises';

import { type Browser, type BrowserContext, chromium, type Page, webkit } from 'playwright';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest';

import { type Answer, launch, SCRIPT, type Site, startSite } from './test-support/site.js';

const STEP_TIMEOUT_MS = 5_000;

const WORKER = `
  importScripts('/baukit-pwa-worker.js');
  const build = BaukitPwa.createBuildCache({
    namePrefix: 'app-',
    build: globalThis.BaukitPwaBuild,
    pages: ['/index.html'],
    ports: {
      fetch: (address, init) => fetch(address, init),
      matchCache: (address) => caches.match(address),
      storeFile: async (name, address, response) =>
        (await caches.open(name)).put(address, response),
      listCacheNames: () => caches.keys(),
      deleteCache: (name) => caches.delete(name),
      claimPages: () => self.clients.claim(),
    },
  });
  self.addEventListener('install', build.onInstall);
  self.addEventListener('activate', build.onActivate);
  self.addEventListener('fetch', BaukitPwa.createFetchListener({
    appOrigin: self.location.origin,
    navigationFallback: '/index.html',
    navigationTimeoutFallback: '/index.html',
    ports: {
      fetch: (request, init) => fetch(request, init),
      matchCache: (request) => caches.match(request),
      putCache: async (strategy, request, response) =>
        (await caches.open(build.name)).put(request, response),
      isCacheable: (response) => response.ok,
      cloneResponse: (response) => response.clone(),
    },
  }));
`;

const appFile = (release: string): string => `/assets/app-${release}.js`;
const lazyFile = (release: string): string => `/assets/lazy-${release}.js`;

let artifact: string;
let site: Site;

function filesOf(release: string): Map<string, Answer> {
  const build = { id: release, files: [appFile(release), lazyFile(release)] };
  const app = `
    globalThis.openLazyPage = () => import('${lazyFile(release)}').then(() => undefined);
    globalThis.workerIsReady = navigator.serviceWorker.register('/sw.js')
      .then(() => navigator.serviceWorker.ready)
      .then(() => undefined);
    document.title = '${release}';
  `;
  return new Map([
    [
      '/index.html',
      {
        type: 'text/html',
        body: `<!doctype html><script type="module" src="${appFile(release)}"></script>`,
      },
    ],
    [appFile(release), { type: SCRIPT, body: app }],
    [lazyFile(release), { type: SCRIPT, body: `document.title = 'lazy ${release}';` }],
    ['/baukit-pwa-worker.js', { type: SCRIPT, body: artifact }],
    [
      '/sw.js',
      { type: SCRIPT, body: `globalThis.BaukitPwaBuild = ${JSON.stringify(build)};\n${WORKER}` },
    ],
  ]);
}

/** Like the web image: a page for every route, and 404 for a script of another release. */
function deploy(release: string): void {
  const files = filesOf(release);
  site.answer = (address) =>
    files.get(address) ?? (address.startsWith('/assets/') ? undefined : files.get('/index.html'));
}

/** Opens the app and loads it again, so that the active worker controls the tab in every browser. */
async function openTab(context: BrowserContext, release: string): Promise<Page> {
  const tab = await context.newPage();
  await tab.goto(site.address);
  await tab.waitForFunction((title) => document.title === title, release);
  await tab.evaluate('workerIsReady');
  await tab.reload();
  await tab.waitForFunction(() => navigator.serviceWorker.controller !== null);
  return tab;
}

async function installUpdate(tab: Page, release: string): Promise<void> {
  await tab.evaluate(async () => {
    const registration = await navigator.serviceWorker.ready;
    await registration.update();
  });
  await expect
    .poll(() => tab.evaluate((app) => caches.match(app).then(Boolean), appFile(release)), {
      timeout: STEP_TIMEOUT_MS,
    })
    .toBe(true);
  await tab.waitForFunction(async () => {
    const { installing } = await navigator.serviceWorker.ready;
    return installing === null;
  });
}

async function openLazyPage(tab: Page, release: string): Promise<void> {
  await tab.evaluate('openLazyPage()');
  expect(await tab.title()).toBe(`lazy ${release}`);
}

beforeAll(async () => {
  artifact = await readFile(new URL(import.meta.resolve('@baukit/pwa-web/worker')), 'utf8');
});

describe.each([
  ['chromium', chromium],
  ['webkit', webkit],
])('a tab from before an update in %s', (_name, engine) => {
  let browser: Browser;
  let context: BrowserContext;

  beforeAll(async () => {
    browser = await launch(engine);
  });

  afterAll(() => browser.close());

  beforeEach(async () => {
    site = await startSite();
    deploy('one');
    context = await browser.newContext();
    context.setDefaultTimeout(STEP_TIMEOUT_MS);
  });

  afterEach(async () => {
    await context.close();
    await site.stop();
  });

  it('loads a chunk that the server no longer has', async () => {
    const old = await openTab(context, 'one');
    deploy('two');
    await installUpdate(old, 'two');

    await openLazyPage(old, 'one');
  });

  it('keeps its chunks beside a tab of a second old release', async () => {
    const first = await openTab(context, 'one');
    deploy('two');
    await installUpdate(first, 'two');
    const second = await openTab(context, 'two');
    deploy('three');
    await installUpdate(second, 'three');

    await openLazyPage(first, 'one');
    await openLazyPage(second, 'two');
  });

  it('gives way to the new release once it is closed', async () => {
    const old = await openTab(context, 'one');
    deploy('two');
    await installUpdate(old, 'two');
    await old.close();

    const cachesOfNextVisit = async (): Promise<string[]> => {
      const tab = await openTab(context, 'two');
      const names = await tab.evaluate(() => caches.keys());
      await tab.close();
      return names;
    };
    await expect.poll(cachesOfNextVisit, { timeout: STEP_TIMEOUT_MS }).toEqual(['app-two']);
    await site.stop();

    await openLazyPage(await openTab(context, 'two'), 'two');
  });
});
