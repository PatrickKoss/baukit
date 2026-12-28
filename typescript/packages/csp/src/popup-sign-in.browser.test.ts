import { createServer, type RequestListener, type Server } from 'node:http';

import { type Browser, chromium, errors, type Page, webkit } from 'playwright';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest';

import { SECURITY_HEADERS, securityHeaders } from './index.js';

type HeadersFor = (requestUrl: string) => Readonly<Record<string, string>>;

const CALLBACK_PAGE = `<!doctype html><title>callback</title><script>
  document.title = window.opener === null ? 'cut off' : 'connected';
  window.opener?.postMessage(location.search, location.origin);
</script>`;
const APP_PAGE = `<!doctype html><title>app</title><button>Sign in</button><script>
  window.addEventListener('message', (event) => {
    if (event.origin === location.origin) document.title = 'received ' + event.data;
  });
</script>`;

const START_PATH = '/sign-in-popup.html';
const OTHER_START_PATH = '/sign-in-start';
const STEP_TIMEOUT_MS = 5_000;
const CHROMIUM_LAUNCH_ARGS = [
  '--disable-dev-shm-usage',
  '--disable-gpu',
  '--disable-background-networking',
  '--disable-background-timer-throttling',
  '--disable-renderer-backgrounding',
  '--disable-component-update',
  '--disable-extensions',
  '--disable-sync',
  '--metrics-recording-only',
  '--no-first-run',
  '--js-flags=--max-old-space-size=512',
];

const servers: Server[] = [];
const openedPages: Page[] = [];
let browser: Browser;
let headersFor: HeadersFor;
let app: string;
let provider: string;

function pageAt(url: string): string {
  if (url.startsWith('/callback')) return CALLBACK_PAGE;
  if (url !== START_PATH && url !== OTHER_START_PATH) return APP_PAGE;
  return `<!doctype html><title>start</title><script>location.href = '${provider}'</script>`;
}

async function listen(host: string, listener: RequestListener): Promise<string> {
  const server = createServer(listener);
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(0, host, resolve));
  const address = server.address();
  if (address === null || typeof address === 'string') {
    throw new Error('the test server has no port');
  }
  const { family, port } = address;
  return `http://${family === 'IPv6' ? `[${host}]` : host}:${String(port)}`;
}

beforeAll(async () => {
  app = await listen('127.0.0.1', ({ url = '/' }, response) => {
    response.writeHead(200, { 'Content-Type': 'text/html', ...headersFor(url) });
    response.end(pageAt(url));
  });
  provider = await listen('::1', (_request, response) => {
    response.writeHead(200, { 'Content-Type': 'text/html' });
    response.end(`<!doctype html><a href="${app}/callback?code=x&state=y">Allow</a>`);
  });
});

afterAll(() => {
  for (const server of servers) {
    server.close();
  }
});

/** Opens `popupUrl` from the app and follows the provider's link back to the callback. */
async function signInOnce(popupUrl: string): Promise<{ page: Page; popup: Page }> {
  const page = await browser.newPage();
  openedPages.push(page);
  page.context().setDefaultTimeout(STEP_TIMEOUT_MS);
  await page.goto(app);
  await page.evaluate((url) => {
    document.querySelector('button')?.addEventListener('click', () => window.open(url));
  }, popupUrl);
  const opened = page.waitForEvent('popup');
  await page.click('button');
  const popup = await opened;
  openedPages.push(popup);
  await popup.click('a');
  await popup.waitForURL(`${app}/callback?code=x&state=y`);
  await popup.waitForFunction(() => document.title !== 'callback');
  return { page, popup };
}

/**
 * Signs in, in WebKit a second time when a page stopped loading. A response with another opener policy
 * moves the page to a new process, and a busy WebKit cancels the load during that move: the protocol log
 * then ends with `provisionalLoadFailed`, "Load request cancelled". Playwright reports only a timeout.
 */
async function signIn(popupUrl = provider): Promise<{ page: Page; popup: Page }> {
  try {
    return await signInOnce(popupUrl);
  } catch (error) {
    const loadLost = error instanceof errors.TimeoutError && browser.browserType() === webkit;
    if (!loadLost) throw error;
    return await signInOnce(popupUrl);
  }
}

describe.each([
  ['chromium', chromium],
  ['webkit', webkit],
])('a cross-origin sign-in popup in %s', (name, engine) => {
  beforeAll(async () => {
    browser = await engine.launch(name === 'chromium' ? { args: CHROMIUM_LAUNCH_ARGS } : {});
  });

  afterAll(() => browser.close());

  afterEach(async () => {
    while (openedPages.length > 0) {
      const page = openedPages.pop();
      if (page !== undefined && !page.isClosed()) {
        await page.close();
      }
    }
  });

  beforeEach(() => {
    headersFor = (requestUrl) => securityHeaders({ popupSignIn: true, requestUrl });
  });

  it('returns the sign-in result to the page that opened it', async () => {
    const { page, popup } = await signIn();

    expect(await popup.title()).toBe('connected');
    await page.waitForFunction(() => document.title === 'received ?code=x&state=y');
  });

  it('returns the sign-in result when the popup starts on the sign-in page of the app', async () => {
    const { page, popup } = await signIn(`${app}${START_PATH}`);

    expect(await popup.title()).toBe('connected');
    await page.waitForFunction(() => document.title === 'received ?code=x&state=y');
  });

  it('is cut off when the popup starts on another page of the app', async () => {
    const { popup } = await signIn(`${app}${OTHER_START_PATH}`);

    expect(await popup.title()).toBe('cut off');
  });

  it('is cut off by the headers of a product without popup sign-in', async () => {
    headersFor = (requestUrl) => securityHeaders({ popupSignIn: false, requestUrl });

    const { page, popup } = await signIn();

    expect(await popup.title()).toBe('cut off');
    expect(await page.title()).toBe('app');
  });

  it('is cut off when the callback page sends an opener policy', async () => {
    headersFor = () => ({
      ...SECURITY_HEADERS,
      'Cross-Origin-Opener-Policy': 'same-origin-allow-popups',
    });

    const { popup } = await signIn();

    expect(await popup.title()).toBe('cut off');
  });
});
