import { createServer, type RequestListener, type Server } from 'node:http';

import { type Browser, chromium, type Page, webkit } from 'playwright';
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';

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

const START_PATH = '/sign-in-start';

const servers: Server[] = [];
let browser: Browser;
let headersFor: HeadersFor;
let app: string;
let provider: string;

function pageAt(url: string): string {
  if (url.startsWith('/callback')) return CALLBACK_PAGE;
  if (url !== START_PATH) return APP_PAGE;
  return `<!doctype html><title>start</title><script>location.href = '${provider}'</script>`;
}

async function listen(host: string, listener: RequestListener): Promise<string> {
  const server = createServer(listener);
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (address === null || typeof address === 'string') {
    throw new Error('the test server has no port');
  }
  return `http://${host}:${String(address.port)}`;
}

beforeAll(async () => {
  app = await listen('localhost', ({ url = '/' }, response) => {
    response.writeHead(200, { 'Content-Type': 'text/html', ...headersFor(url) });
    response.end(pageAt(url));
  });
  provider = await listen('127.0.0.1', (_request, response) => {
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
async function signIn(popupUrl = provider): Promise<{ page: Page; popup: Page }> {
  const page = await browser.newPage();
  await page.goto(app);
  await page.evaluate((url) => {
    document.querySelector('button')?.addEventListener('click', () => window.open(url));
  }, popupUrl);
  const opened = page.waitForEvent('popup');
  await page.click('button');
  const popup = await opened;
  await popup.click('a');
  await popup.waitForURL(`${app}/callback?code=x&state=y`);
  await popup.waitForFunction(() => document.title !== 'callback');
  return { page, popup };
}

describe.each([
  ['chromium', chromium],
  ['webkit', webkit],
])('a cross-origin sign-in popup in %s', (_name, engine) => {
  beforeAll(async () => {
    browser = await engine.launch();
  });

  afterAll(() => browser.close());

  beforeEach(() => {
    headersFor = (requestUrl) => securityHeaders({ popupSignIn: true, requestUrl });
  });

  it('returns the sign-in result to the page that opened it', async () => {
    const { page, popup } = await signIn();

    expect(await popup.title()).toBe('connected');
    await page.waitForFunction(() => document.title === 'received ?code=x&state=y');
  });

  it('returns the sign-in result when the popup starts on a page of the app', async () => {
    const { page, popup } = await signIn(`${app}${START_PATH}`);

    expect(await popup.title()).toBe('connected');
    await page.waitForFunction(() => document.title === 'received ?code=x&state=y');
  });

  it('returns the sign-in result when the start page of the app sends no opener policy', async () => {
    headersFor = (requestUrl) =>
      requestUrl === START_PATH ? {} : securityHeaders({ popupSignIn: true, requestUrl });

    const { page, popup } = await signIn(`${app}${START_PATH}`);

    expect(await popup.title()).toBe('connected');
    await page.waitForFunction(() => document.title === 'received ?code=x&state=y');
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
