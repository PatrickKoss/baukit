import { randomUUID } from 'node:crypto';

import { isBoolean, isNonNegativeSafeInteger, isRecord, isString } from '@baukit/type-guards';
import { expect, test, type APIRequestContext } from '@playwright/test';

import { apiUrl, recordIssuedTokens, signInNewUser } from './session';

/** One page a row, so every catch-up crosses page boundaries. */
const PAGE_SIZE = '1';
const MAX_PAGES = 50;
const UNAUTHORIZED = 401;
const ERASURE_POLLS = 60;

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
  cursor?: { readonly revision: number; readonly id: string; readonly horizon?: number };
}

function isChange(value: unknown): value is Change {
  return (
    isRecord(value) &&
    isString(value['id']) &&
    isBoolean(value['deleted']) &&
    (value['name'] === undefined || isString(value['name']))
  );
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

async function writeItem(request: APIRequestContext, token: string, path: string, name: string): Promise<string> {
  const response = path === '/items'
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
async function tryPullPage(request: APIRequestContext, token: string, device: Device): Promise<boolean | undefined> {
  const query = new URLSearchParams({ limit: PAGE_SIZE, deviceId: device.id });
  if (device.cursor !== undefined) {
    query.set('afterRevision', String(device.cursor.revision));
    query.set('afterId', device.cursor.id);
    if (device.cursor.horizon !== undefined) query.set('horizonRevision', String(device.cursor.horizon));
  }
  const response = await request.get(`${apiUrl}/sync/items?${query.toString()}`, { headers: bearer(token) });
  if (response.status() === UNAUTHORIZED) return undefined;
  expect(response.status()).toBe(200);
  const page: unknown = await response.json();
  if (!isPullPage(page)) {
    throw new Error('the pull answered a page of another shape');
  }
  for (const change of page.changes) {
    if (change.deleted || change.name === undefined) device.items.delete(change.id);
    else device.items.set(change.id, change.name);
  }
  device.cursor = { revision: page.nextRevision, id: page.nextId, ...(page.horizonRevision === undefined ? {} : { horizon: page.horizonRevision }) };
  return page.more;
}

async function pullPage(request: APIRequestContext, token: string, device: Device): Promise<boolean> {
  const more = await tryPullPage(request, token, device);
  if (more === undefined) throw new Error(`device ${device.id} was refused`);
  return more;
}

/** Pulls until the API refuses the erased account; returns how many pages it got. */
async function pullUntilRefused(request: APIRequestContext, token: string, device: Device): Promise<number> {
  for (let pages = 0; pages < MAX_PAGES; pages += 1) {
    if ((await tryPullPage(request, token, device)) === undefined) return pages;
  }
  throw new Error(`device ${device.id} was still served after ${String(MAX_PAGES)} pages`);
}

async function catchUp(request: APIRequestContext, token: string, device: Device): Promise<void> {
  for (let page = 0; page < MAX_PAGES; page += 1) {
    if (!(await pullPage(request, token, device))) return;
  }
  throw new Error(`device ${device.id} did not catch up in ${String(MAX_PAGES)} pages`);
}

// Requests run one at a time: a write's SyncPull line follows its commit, so a pull running
// beside a write could log before it.
test('two devices of one account pull the same items with their own cursors', async ({ context, page }) => {
  const issuedTokens = recordIssuedTokens(context);
  await signInNewUser(page);
  const token = (await issuedTokens()).at(-1);
  if (token === undefined) throw new Error('the sign-in issued no access token');
  const phone: Device = { id: randomUUID(), items: new Map() };
  const laptop: Device = { id: randomUUID(), items: new Map() };

  const first = await writeItem(page.request, token, '/items', 'first');
  const second = await writeItem(page.request, token, '/items', 'second');
  await catchUp(page.request, token, phone);
  await pullPage(page.request, token, laptop);
  await writeItem(page.request, token, `/items/${first}`, 'first renamed');
  const deleted = await page.request.delete(`${apiUrl}/items/${second}`, { headers: bearer(token) });
  expect(deleted.ok()).toBe(true);
  await catchUp(page.request, token, laptop);
  await catchUp(page.request, token, phone);

  const expected = new Map([[first, 'first renamed']]);
  expect(phone.items).toEqual(expected);
  expect(laptop.items).toEqual(expected);
});

async function erasureState(request: APIRequestContext, token: string, location: string): Promise<string> {
  const response = await request.get(`${apiUrl}${location}`, { headers: bearer(token) });
  expect(response.ok()).toBe(true);
  const body: unknown = await response.json();
  if (!isRecord(body) || !isString(body['status'])) throw new Error('the erasure status carried no status');
  return body['status'];
}

// The devices pull while the account is erased: each pull lands before the erase commits or is
// refused after it. Nobody writes items in this phase.
test('erasing the account while two devices pull stops both devices', async ({ context, page }) => {
  const issuedTokens = recordIssuedTokens(context);
  await signInNewUser(page);
  const token = (await issuedTokens()).at(-1);
  if (token === undefined) throw new Error('the sign-in issued no access token');
  const phone: Device = { id: randomUUID(), items: new Map() };
  const laptop: Device = { id: randomUUID(), items: new Map() };
  for (const name of ['one', 'two', 'three']) await writeItem(page.request, token, '/items', name);
  await pullPage(page.request, token, phone);

  const erase = page.request.delete(`${apiUrl}/me`, {
    headers: { ...bearer(token), 'idempotency-key': `erase-${randomUUID()}` },
  });
  const [erased] = await Promise.all([
    erase,
    pullUntilRefused(page.request, token, phone),
    pullUntilRefused(page.request, token, laptop),
  ]);
  expect([200, 202]).toContain(erased.status());
  const body: unknown = await erased.json();
  if (!isRecord(body) || !isString(body['operationId'])) throw new Error('the erasure carried no operation id');
  const location = `/me/erasures/${body['operationId']}`;
  let state = await erasureState(page.request, token, location);
  for (let poll = 0; state === 'pending' && poll < ERASURE_POLLS; poll += 1) {
    await page.waitForTimeout(500);
    state = await erasureState(page.request, token, location);
  }
  expect(state).toBe('completed');
  expect(await tryPullPage(page.request, token, phone)).toBeUndefined();
  expect(await tryPullPage(page.request, token, laptop)).toBeUndefined();
});
