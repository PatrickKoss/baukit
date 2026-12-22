import { randomUUID } from 'node:crypto';

import { isBoolean, isNonNegativeSafeInteger, isRecord, isString } from '@baukit/type-guards';
import {
  expect,
  test,
  type APIRequestContext,
  type BrowserContext,
  type Page,
} from '@playwright/test';

import { apiUrl, recordIssuedTokens, signInNewUser } from './session';

/** One page a row, so every catch-up crosses page boundaries. */
const PAGE_SIZE = '1';
const MAX_PAGES = 50;
const UNAUTHORIZED = 401;
const ERASURE_POLLS = 60;
/** Polls in which an erasure that must stay `pending` may not reach an end state. */
const PENDING_POLLS = 10;
/** A pull caught up with an account keeps pulling until the erase refuses it. */
const REFUSAL_DEADLINE_MS = 60_000;
const TEST_MARGIN_MS = 30_000;
/** Pause between repeated requests while the erase runs. */
const PACE_MS = 100;
const CREATED = 201;
const CONFLICT = 409;
const TOO_MANY_REQUESTS = 429;
/**
 * The state the erasure reaches. A stack that cannot delete the identity sets `E2E_ERASURE_STATE`:
 * `pending` when the provider refuses the placeholder credential, such as a Clerk or WorkOS app
 * signing in through Keycloak, because the erasure keeps retrying; `failed` when the admin URL
 * answers a bare 404.
 */
const expectedErasureState = process.env['E2E_ERASURE_STATE'] ?? 'completed';

interface Change {
  readonly id: string;
  readonly deleted: boolean;
  readonly name?: string;
}

interface PullPage {
  readonly changes: readonly Change[];
  readonly nextRevision: number;
  readonly nextId: string;
  readonly more: boolean;
  readonly horizonRevision?: number;
}

/** A device of the signed-in account: its own id, cursor and copy of the items. */
interface Device {
  readonly id: string;
  readonly items: Map<string, string>;
  cursor?:
    { readonly revision: number; readonly id: string; readonly horizon?: number } | undefined;
}

function isChange(value: unknown): value is Change {
  return (
    isRecord(value) &&
    isString(value['id']) &&
    isBoolean(value['deleted']) &&
    (value['name'] === undefined || isString(value['name']))
  );
}

/** The error code of an API error envelope, `undefined` for any other body. */
function resyncCode(body: unknown): string | undefined {
  if (!isRecord(body)) return undefined;
  const error = body['error'];
  if (!isRecord(error)) return undefined;
  const code = error['code'];
  return isString(code) ? code : undefined;
}

function isPullPage(value: unknown): value is PullPage {
  return (
    isRecord(value) &&
    Array.isArray(value['changes']) &&
    value['changes'].every(isChange) &&
    isNonNegativeSafeInteger(value['nextRevision']) &&
    isString(value['nextId']) &&
    isBoolean(value['more']) &&
    (value['horizonRevision'] === undefined || isNonNegativeSafeInteger(value['horizonRevision']))
  );
}

function bearer(token: string): Record<string, string> {
  return { authorization: `Bearer ${token}` };
}

/** Signs a new user in, whose account holds no items yet, and returns their access token. */
async function signInForToken(context: BrowserContext, page: Page): Promise<string> {
  const issuedTokens = recordIssuedTokens(context);
  await signInNewUser(page);
  const token = (await issuedTokens()).at(-1);
  if (token === undefined) throw new Error('the sign-in issued no access token');
  return token;
}

async function writeItem(
  request: APIRequestContext,
  token: string,
  path: string,
  name: string,
): Promise<string> {
  const response =
    path === '/items'
      ? await request.post(`${apiUrl}${path}`, { headers: bearer(token), data: { name } })
      : await request.put(`${apiUrl}${path}`, { headers: bearer(token), data: { name } });
  expect(response.ok()).toBe(true);
  const body: unknown = await response.json();
  if (!isRecord(body) || !isString(body['id'])) {
    throw new Error('the item response carried no id');
  }
  return body['id'];
}

/** One page for the device: `true` while more pages wait, `undefined` once the API refuses the account. */
async function tryPullPage(
  request: APIRequestContext,
  token: string,
  device: Device,
): Promise<boolean | undefined> {
  const query = new URLSearchParams({ limit: PAGE_SIZE, deviceId: device.id });
  if (device.cursor !== undefined) {
    query.set('afterRevision', String(device.cursor.revision));
    query.set('afterId', device.cursor.id);
    if (device.cursor.horizon !== undefined)
      query.set('horizonRevision', String(device.cursor.horizon));
  }
  const response = await request.get(`${apiUrl}/sync/items?${query.toString()}`, {
    headers: bearer(token),
  });
  if (response.status() === UNAUTHORIZED) return undefined;
  if (response.status() === CONFLICT) {
    expect(resyncCode(await response.json())).toBe('resync_required');
    device.cursor = undefined;
    device.items.clear();
    return true;
  }
  expect(response.status()).toBe(200);
  const page: unknown = await response.json();
  if (!isPullPage(page)) {
    throw new Error('the pull answered a page of another shape');
  }
  for (const change of page.changes) {
    if (change.deleted || change.name === undefined) device.items.delete(change.id);
    else device.items.set(change.id, change.name);
  }
  device.cursor = {
    revision: page.nextRevision,
    id: page.nextId,
    ...(page.horizonRevision === undefined ? {} : { horizon: page.horizonRevision }),
  };
  return page.more;
}

async function pullPage(
  request: APIRequestContext,
  token: string,
  device: Device,
): Promise<boolean> {
  const more = await tryPullPage(request, token, device);
  if (more === undefined) throw new Error(`device ${device.id} was refused`);
  return more;
}

/**
 * Repeats `step` until the API refuses the erased account, `PACE_MS` apart so a slow erase does not
 * flood the trace; returns how many steps it served.
 */
async function untilRefused(
  page: Page,
  name: string,
  step: () => Promise<boolean>,
): Promise<number> {
  const deadline = Date.now() + REFUSAL_DEADLINE_MS;
  let served = 0;
  while (Date.now() < deadline) {
    if (!(await step())) return served;
    served += 1;
    await page.waitForTimeout(PACE_MS);
  }
  throw new Error(
    `${name} was still served ${String(REFUSAL_DEADLINE_MS)} ms after the erase started`,
  );
}

/**
 * Creates an item: `true` when the API stored or throttled it, `false` once it refuses the account.
 * An erase that admits writes while it runs lets the loop reach the item-write limit.
 */
async function tryCreate(
  request: APIRequestContext,
  token: string,
  name: string,
): Promise<boolean> {
  const response = await request.post(`${apiUrl}/items`, {
    headers: bearer(token),
    data: { name },
  });
  if (response.status() === UNAUTHORIZED) return false;
  if (response.status() === TOO_MANY_REQUESTS) return true;
  expect(response.status()).toBe(CREATED);
  return true;
}

async function catchUp(request: APIRequestContext, token: string, device: Device): Promise<void> {
  for (let page = 0; page < MAX_PAGES; page += 1) {
    if (!(await pullPage(request, token, device))) return;
  }
  throw new Error(`device ${device.id} did not catch up in ${String(MAX_PAGES)} pages`);
}

// Requests run one at a time: a write's SyncPull line follows its commit, so a pull running
// beside a write could log before it.
test('two devices of one account pull the same items with their own cursors', async ({
  context,
  page,
}) => {
  const token = await signInForToken(context, page);
  const phone: Device = { id: randomUUID(), items: new Map() };
  const laptop: Device = { id: randomUUID(), items: new Map() };

  const first = await writeItem(page.request, token, '/items', 'first');
  const second = await writeItem(page.request, token, '/items', 'second');
  await catchUp(page.request, token, phone);
  await pullPage(page.request, token, laptop);
  await writeItem(page.request, token, `/items/${first}`, 'first renamed');
  const deleted = await page.request.delete(`${apiUrl}/items/${second}`, {
    headers: bearer(token),
  });
  expect(deleted.ok()).toBe(true);
  await catchUp(page.request, token, laptop);
  await catchUp(page.request, token, phone);

  const expected = new Map([[first, 'first renamed']]);
  expect(phone.items).toEqual(expected);
  expect(laptop.items).toEqual(expected);
});

async function erasureState(
  request: APIRequestContext,
  token: string,
  location: string,
): Promise<string> {
  const response = await request.get(`${apiUrl}${location}`, { headers: bearer(token) });
  expect(response.ok()).toBe(true);
  const body: unknown = await response.json();
  if (!isRecord(body) || !isString(body['status']))
    throw new Error('the erasure status carried no status');
  return body['status'];
}

// The devices pull and the phone keeps creating items while the account is erased. Each request
// lands before the erase commits or is refused after it. A create runs under the subject lock, so
// it either commits before the erase deletes the rows or waits and is refused.
test('erasing the account while two devices pull stops both devices', async ({
  baseURL,
  browser,
}) => {
  test.setTimeout(REFUSAL_DEADLINE_MS + TEST_MARGIN_MS);
  if (baseURL === undefined) throw new Error('The stack config must set a baseURL.');
  const context = await browser.newContext({
    baseURL,
    storageState: { cookies: [], origins: [] },
  });
  try {
    const page = await context.newPage();
    const token = await signInForToken(context, page);
    const phone: Device = { id: randomUUID(), items: new Map() };
    const laptop: Device = { id: randomUUID(), items: new Map() };
    for (const name of ['one', 'two', 'three']) {
      await writeItem(page.request, token, '/items', name);
    }
    await pullPage(page.request, token, phone);

    const erase = page.request.delete(`${apiUrl}/me`, {
      headers: { ...bearer(token), 'idempotency-key': `erase-${randomUUID()}` },
    });
    const [erased] = await Promise.all([
      erase,
      untilRefused(
        page,
        'phone pulls',
        async () => (await tryPullPage(page.request, token, phone)) !== undefined,
      ),
      untilRefused(
        page,
        'laptop pulls',
        async () => (await tryPullPage(page.request, token, laptop)) !== undefined,
      ),
      untilRefused(page, 'phone creates', async () =>
        tryCreate(page.request, token, `during erase ${randomUUID()}`),
      ),
    ]);
    expect([200, 202]).toContain(erased.status());
    const body: unknown = await erased.json();
    if (!isRecord(body) || !isString(body['operationId']))
      throw new Error('the erasure carried no operation id');
    const location = `/me/erasures/${body['operationId']}`;
    let state = await erasureState(page.request, token, location);
    const polls = expectedErasureState === 'pending' ? PENDING_POLLS : ERASURE_POLLS;
    for (let poll = 0; state === 'pending' && poll < polls; poll += 1) {
      await page.waitForTimeout(500);
      state = await erasureState(page.request, token, location);
    }
    expect(state).toBe(expectedErasureState);
    expect(await tryPullPage(page.request, token, phone)).toBeUndefined();
    expect(await tryPullPage(page.request, token, laptop)).toBeUndefined();
  } finally {
    await context.close();
  }
});
