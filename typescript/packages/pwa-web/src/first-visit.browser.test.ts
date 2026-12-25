import { readFile } from 'node:fs/promises';
import { createServer, type Server, type ServerResponse } from 'node:http';

import { type Browser, type BrowserContext, chromium, type Page, webkit } from 'playwright';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest';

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

const SCRIPT = 'text/javascript';
const JSON_TYPE = 'application/json';

interface Answer {
  readonly type: string;
  readonly body: string;
  readonly cacheControl?: string;
}

let artifact: string;
let answers: Map<string, Answer>;
let server: Server;
let app: string;
let heldForTheWorker: (() => void)[];
let isSecondPageRequested: boolean;

function send(response: ServerResponse, answer: Answer): void {
  const { type, body, cacheControl = 'no-cache' } = answer;
  response.writeHead(200, { 'Content-Type': type, 'Cache-Control': cacheControl }).end(body);
}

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

async function startServer(): Promise<void> {
  heldForTheWorker = [];
  isSecondPageRequested = false;
  server = createServer(({ url = '/' }, response) => {
    answer(url, response);
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (address === null || typeof address === 'string') {
    throw new Error('the test server has no port');
  }
  app = `http://localhost:${String(address.port)}`;
}

async function stopServer(): Promise<void> {
  if (!server.listening) return;
  server.closeAllConnections();
  await new Promise<void>((resolve) => {
    server.close(() => {
      resolve();
    });
  });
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
    browser = await engine.launch(
      name === 'chromium' ? { args: ['--disable-dev-shm-usage', '--disable-gpu'] } : {},
    );
  });

  afterAll(() => browser.close());

  beforeEach(async () => {
    await startServer();
    context = await browser.newContext();
    context.setDefaultTimeout(STEP_TIMEOUT_MS);
    const first = await context.newPage();
    await first.goto(app);
    await expect.poll(() => heldForTheWorker.length, { timeout: STEP_TIMEOUT_MS }).toBe(1);
    second = await context.newPage();
    await second.goto(`${app}${SECOND_PAGE}`);
    await second.waitForFunction(() => document.title === 'second');
  });

  afterEach(async () => {
    await context.close();
    await stopServer();
  });

  it('opens again without a network', async () => {
    await untilStored(second, FILES_OF_THE_SECOND_PAGE);
    await stopServer();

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
