import { expect, test, type APIResponse, type Response, type Route } from '@playwright/test';

import {
  apiUrl,
  expectNoToken,
  persistedBrowserState,
  recordIssuedTokens,
  refreshUrl,
  signedIn,
  signInButton,
  signInNewUser,
  waitsForRefreshLock,
} from './session';
import { tokenPlaces } from './stored-tokens';

const FOREIGN_ORIGIN = 'http://foreign.test';

async function holdsAccessToken(response: APIResponse | Response): Promise<boolean> {
  return (await response.text()).includes('accessToken');
}

test('a reload restores the session from the HttpOnly cookie and storage holds no token', async ({
  context,
  page,
}) => {
  const issuedTokens = recordIssuedTokens(context);
  const user = await signInNewUser(page);
  expectNoToken(await persistedBrowserState(page), await issuedTokens());

  await page.reload();
  await expect(signedIn(page, user)).toBeVisible();

  const tokens = await issuedTokens();
  expect(tokens.length).toBeGreaterThanOrEqual(2);
  expectNoToken(await persistedBrowserState(page), tokens);
  const sessionCookies = (await context.cookies(apiUrl))
    .filter(({ name }) => name.endsWith('-session'))
    .map(({ httpOnly, sameSite }) => ({ httpOnly, sameSite }));
  expect(sessionCookies).toEqual([{ httpOnly: true, sameSite: 'Strict' }]);
});

test('the storage check names each place that holds a token', async ({ page }) => {
  await page.goto('/');
  await expect(signInButton(page)).toBeVisible();
  const token = ['header', 'payload', 'signature']
    .map((part) => Buffer.from(JSON.stringify({ part })).toString('base64url'))
    .join('.');
  await page.evaluate(async (planted) => {
    localStorage.setItem('planted', planted);
    await new Promise<void>((resolve, reject) => {
      const request = indexedDB.open('planted-tokens', 1);
      request.onupgradeneeded = () => {
        const store = request.result.createObjectStore('records');
        store.put({ nested: [planted] }, 'in-value');
        store.put(new Map([['access', planted]]), 'in-map');
        store.put(new TextEncoder().encode(planted), 'in-bytes');
        store.put('no token', 'without');
        store.put('no token', planted);
      };
      request.onsuccess = () => {
        request.result.close();
        resolve();
      };
      request.onerror = () => {
        reject(new Error('could not plant the tokens'));
      };
    });
  }, token);

  const places = tokenPlaces(await persistedBrowserState(page), []);
  expect(places.sort()).toEqual([
    'indexedDB > planted-tokens > records > (name holds a token)',
    'indexedDB > planted-tokens > records > in-bytes',
    'indexedDB > planted-tokens > records > in-map',
    'indexedDB > planted-tokens > records > in-value',
    'localStorage > planted',
  ]);
});

test('two tabs that reload together refresh once', async ({ context, page }) => {
  const user = await signInNewUser(page);
  const second = await context.newPage();
  await second.goto('/');
  await expect(signedIn(second, user)).toBeVisible();

  let refreshes = 0;
  let release: () => void = () => undefined;
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  await context.route(refreshUrl, async (route: Route) => {
    refreshes += 1;
    if (refreshes === 1) await held;
    await route.continue();
  });

  await page.reload();
  await expect.poll(() => refreshes).toBe(1);
  await second.reload();
  await expect.poll(() => waitsForRefreshLock(second)).toBe(true);
  release();

  await expect(signedIn(page, user)).toBeVisible();
  await expect(signedIn(second, user)).toBeVisible();
  expect(refreshes).toBe(1);
});

test('a reload while the API is unreachable keeps the account until it returns', async ({
  context,
  page,
}) => {
  const user = await signInNewUser(page);
  await context.route(`${apiUrl}/**`, (route) => route.abort('internetdisconnected'));

  await page.reload();
  await expect(page.getByText(/^Signed in as /u)).toBeVisible();
  await expect(signInButton(page)).toHaveCount(0);

  await context.unroute(`${apiUrl}/**`);
  await page.reload();
  await expect(signedIn(page, user)).toBeVisible();
});

test('signing out in one tab signs out the other', async ({ context, page }) => {
  const user = await signInNewUser(page);
  const second = await context.newPage();
  await second.goto('/');
  await expect(signedIn(second, user)).toBeVisible();

  await page.getByRole('button', { name: 'Profile' }).click();
  await page.getByRole('menuitem', { name: 'Sign out' }).click();

  await expect(signInButton(second)).toBeVisible();
  await expect(signedIn(second, user)).toHaveCount(0);
  await second.reload();
  await expect(signInButton(second)).toBeVisible();
});

test('a foreign origin cannot obtain a token from the session cookie', async ({
  context,
  page,
}) => {
  await signInNewUser(page);
  const foreign = await context.newPage();
  await foreign.route(`${FOREIGN_ORIGIN}/**`, (route) =>
    route.fulfill({ contentType: 'text/html', body: '<!doctype html><title>foreign</title>' }),
  );
  await foreign.goto(`${FOREIGN_ORIGIN}/`);

  const fetched = await foreign.evaluate(async (url) => {
    try {
      const response = await fetch(url, {
        method: 'POST',
        credentials: 'include',
        headers: { 'X-Baukit-Session': '1' },
      });
      return `answered with status ${String(response.status)}`;
    } catch (error) {
      return `blocked: ${String(error)}`;
    }
  }, refreshUrl);
  expect(fetched).toMatch(/^blocked: /u);

  const posted = foreign.waitForResponse(refreshUrl);
  await foreign.evaluate((url) => {
    const form = document.createElement('form');
    form.method = 'POST';
    form.action = url;
    document.body.append(form);
    form.submit();
  }, refreshUrl);
  const formResponse = await posted;
  expect(formResponse.status()).toBe(403);
  expect(await holdsAccessToken(formResponse)).toBe(false);

  const forged = await context.request.post(refreshUrl, {
    headers: { Origin: FOREIGN_ORIGIN, 'X-Baukit-Session': '1' },
  });
  expect(forged.status()).toBe(403);
  expect(await holdsAccessToken(forged)).toBe(false);
});

test('API responses are not sniffed and session responses are not cached', async ({
  context,
  page,
}) => {
  await signInNewUser(page);
  const response = await context.request.post(refreshUrl, {
    headers: { Origin: new URL(page.url()).origin, 'X-Baukit-Session': '1' },
  });
  expect(response.status()).toBe(200);
  expect(response.headers()['cache-control']).toBe('no-store');
  expect(response.headers()['x-content-type-options']).toBe('nosniff');
  const anonymous = await context.request.get(`${apiUrl}/me`, { headers: { Authorization: '' } });
  expect(anonymous.status()).toBe(401);
  expect(anonymous.headers()['x-content-type-options']).toBe('nosniff');
});
