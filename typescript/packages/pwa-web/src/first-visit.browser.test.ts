import { readFile } from 'node:fs/promises';
import type { ServerResponse } from 'node:http';

import { type Browser, type BrowserContext, chromium, type Page, webkit } from 'playwright';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest';

import { type Answer, launch, SCRIPT, send, type Site, startSite } from './test-support/site.js';

/** Longer than the worker needs to install and claim, so the answer of the page comes after both. */
const LATE_ANSWER_MS = 1_000;
const STEP_TIMEOUT_MS = 5_000;
const SECOND_PAGE = '/second';
const TOKEN = 'one-time-7Q2K9XW4';
const FILES_OF_THE_SECOND_PAGE = ['/assets/app.js', '/assets/second.js', '/runtime-config.json'];

const SHELL = `<!doctype html><title>loading</title>
<script src="/baukit-pwa-worker.js"></script>
<script type="module" src="/assets/app.js"></script>`;

const APP = `
  const read = async (address) => (await fetch(address)).text();
  await read('/runtime-config.json');
  await Promise.allSettled([
    read('/api/v1/notes'),
    read('/private.json'),
    read('/assets/chart.js?token=${TOKEN}'),
  ]);
  BaukitPwa.reportLoadedFiles();
  void navigator.serviceWorker.register('/sw.js');
  if (location.pathname === '${SECOND_PAGE}') {
    await import('/assets/second.js');
  } else {
    document.title = 'first';
  }
`;

const WORKER = `
  importScripts('/baukit-pwa-worker.js');
  const CACHE = 'app-v1';
  const options = {
    appOrigin: self.location.origin,
    navigationFallback: '/index.html',
    navigationTimeoutFallback: '/index.html',
    storedPaths: ['/runtime-config.json'],
    ports: {
      fetch: (request, init) => fetch(request, init),
      matchCache: (request) => caches.match(request),
      putCache: async (strategy, request, response) =>
        (await caches.open(CACHE)).put(request, response),
      isCacheable: (response) => response.ok,
      cloneResponse: (response) => response.clone(),
    },
  };
  self.addEventListener('install', (event) => {
    const store = async () => (await caches.open(CACHE)).add('/index.html');
    event.waitUntil(store().then(() => self.skipWaiting()));
  });
  self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()));
  self.addEventListener('fetch', BaukitPwa.createFetchListener(options));
  self.addEventListener('message', BaukitPwa.createLoadedFilesListener({
    ...options,
    newRequest: (address) => new Request(address),
    claimPages: () => self.clients.claim(),
  }));
`;

const JSON_TYPE = 'application/json';

let artifact: string;
let answers: Map<string, Answer>;
let site: Site;
let heldForTheWorker: (() => void)[];
let isSecondPageRequested: boolean;

/** Holds the shell for the worker until the second page is asked for, and answers that page late. */
function answer(address: string, response: ServerResponse): void {
  const shell: Answer = { type: 'text/html', body: SHELL };
  if (address === SECOND_PAGE) {
    isSecondPageRequested = true;
    for (const release of heldForTheWorker) release();
    setTimeout(() => {
      send(response, shell);
    }, LATE_ANSWER_MS);
    return;
  }
  if (address === '/index.html' && !isSecondPageRequested) {
    heldForTheWorker.push(() => {
      send(response, shell);
    });
    return;
  }
  send(response, answers.get(address) ?? shell);
}

function storedPaths(page: Page): Promise<string[]> {
  return page.evaluate(async () => {
    const cache = await caches.open('app-v1');
    const requests = await cache.keys();
    return requests.map(({ url }) => url.slice(location.origin.length)).sort();
  });
}

async function untilStored(page: Page, expected: readonly string[]): Promise<void> {
  await expect
    .poll(() => storedPaths(page), { timeout: STEP_TIMEOUT_MS })
    .toEqual(expect.arrayContaining([...expected]));
}

beforeAll(async () => {
  const worker = new URL(import.meta.resolve('@baukit/pwa-web/worker'));
  artifact = await readFile(worker, 'utf8');
  answers = new Map<string, Answer>([
    ['/baukit-pwa-worker.js', { type: SCRIPT, body: artifact }],
    ['/sw.js', { type: SCRIPT, body: WORKER }],
    ['/assets/app.js', { type: SCRIPT, body: APP }],
    ['/assets/second.js', { type: SCRIPT, body: "document.title = 'second';" }],
    [`/assets/chart.js?token=${TOKEN}`, { type: SCRIPT, body: '' }],
    ['/api/v1/notes', { type: JSON_TYPE, body: '["note"]' }],
    ['/private.json', { type: JSON_TYPE, body: '["note"]', cacheControl: 'private' }],
    ['/runtime-config.json', { type: JSON_TYPE, body: '{}', cacheControl: 'no-store' }],
  ]);
});

describe.each([
  ['chromium', chromium],
  ['webkit', webkit],
])('a page of a slow first visit in %s', (name, engine) => {
  let browser: Browser;
  let context: BrowserContext;
  let second: Page;

  beforeAll(async () => {
    browser = await launch(engine);
  });

  afterAll(() => browser.close());

  beforeEach(async () => {
    heldForTheWorker = [];
    isSecondPageRequested = false;
    site = await startSite(answer);
    context = await browser.newContext();
    context.setDefaultTimeout(STEP_TIMEOUT_MS);
    const first = await context.newPage();
    await first.goto(site.address);
    await expect.poll(() => heldForTheWorker.length, { timeout: STEP_TIMEOUT_MS }).toBe(1);
    second = await context.newPage();
    await second.goto(`${site.address}${SECOND_PAGE}`);
    await second.waitForFunction(() => document.title === 'second');
  });

  afterEach(async () => {
    await context.close();
    await site.stop();
  });

  it('opens again without a network', async () => {
    await untilStored(second, FILES_OF_THE_SECOND_PAGE);
    await site.stop();

    await second.reload();

    await second.waitForFunction(() => document.title === 'second');
  });

  it('stores no API answer, no private answer and no address with a token', async () => {
    await untilStored(second, FILES_OF_THE_SECOND_PAGE);

    expect(await storedPaths(second)).toEqual([
      '/assets/app.js',
      '/assets/second.js',
      '/baukit-pwa-worker.js',
      '/index.html',
      '/runtime-config.json',
    ]);
  });

  it.runIf(name === 'chromium')('gets the worker as its controller', async () => {
    await second.waitForFunction(() => navigator.serviceWorker.controller !== null);
  });
});
