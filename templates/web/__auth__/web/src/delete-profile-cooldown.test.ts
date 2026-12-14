// @vitest-environment jsdom

import { webcrypto } from 'node:crypto';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import {
  HttpError,
  isApiUnavailableError,
  MockFetch,
  UNAVAILABLE_SCOPE_HEADER,
} from '@baukit/api-runtime';

vi.mock('./auth', () => ({
  authClient: {
    accessToken: vi.fn(() => Promise.resolve('token-before-deletion')),
    clearSession: vi.fn(),
  },
}));

import { listItems } from './api';
import { apiAvailability } from './api-availability';
import { createDeleteProfileClient } from './delete-profile';

const RETRY_AFTER_SECONDS = 5;
const OPERATION_ID = '00000000-0000-4000-8000-000000000001';

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('crypto', webcrypto);
});
afterEach(() => {
  vi.unstubAllGlobals();
  apiAvailability.markAvailable();
});

it('keeps the banner closed for a 503 of the deletion status alone', async () => {
  const fetch = new MockFetch().enqueue(
    new Response(null, { status: 503, headers: { 'retry-after': String(RETRY_AFTER_SECONDS) } }),
  );
  vi.stubGlobal('fetch', fetch.fetch);
  const client = await createDeleteProfileClient('private-subject');

  await expect(client.poll(OPERATION_ID)).rejects.toBeInstanceOf(HttpError);

  expect(apiAvailability.retryAt()).toBeUndefined();
  await expect(client.poll(OPERATION_ID)).rejects.toMatchObject({ scope: 'route' });
});

it('puts a service-wide delete 503 into the app-wide cooldown and the banner', async () => {
  const before = Date.now();
  const fetch = new MockFetch().enqueue(
    new Response(null, {
      status: 503,
      headers: {
        'retry-after': String(RETRY_AFTER_SECONDS),
        [UNAVAILABLE_SCOPE_HEADER]: 'service',
      },
    }),
  );
  vi.stubGlobal('fetch', fetch.fetch);
  const client = await createDeleteProfileClient('private-subject');

  await expect(client.erase()).rejects.toBeDefined();

  expect(apiAvailability.retryAt()).toBeGreaterThanOrEqual(before + RETRY_AFTER_SECONDS * 1_000);
  const appCall = await listItems().catch((cause: unknown) => cause);
  expect(isApiUnavailableError(appCall)).toBe(true);
  expect(fetch.requests).toHaveLength(1);
});
