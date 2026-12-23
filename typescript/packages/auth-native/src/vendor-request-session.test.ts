import { createApiFetch } from '@baukit/api-runtime';
import { expect, it } from 'vitest';

import { ClerkNativeClient } from './clerk.js';
import type { SecureStoragePort } from './index.js';
import { createWorkOsNativeClient } from './workos.js';

const UNAUTHORIZED = 401;
const NOW = 1_000_000;
const LIFETIME_SECONDS = 900;

const tokenUntil = (expiresAt: number) =>
  `header.${btoa(JSON.stringify({ sub: 'account-a', exp: expiresAt })).replace(/=+$/u, '')}.signature`;
const currentToken = () => tokenUntil(NOW / 1_000 + LIFETIME_SECONDS);

/** A device whose storage takes a session but does not delete it. */
function lockedStorage(stored = new Map<string, string>()): SecureStoragePort {
  return {
    get: (key) => Promise.resolve(stored.get(key) ?? null),
    set: (key, value) => Promise.resolve(void stored.set(key, value)),
    delete: () => Promise.reject(new Error('locked')),
  };
}

interface TokenClient {
  accessToken(): Promise<string | undefined>;
}

/** A request that the server refuses. From then on `client` answers as `whenRefused` made it. */
function refusedRequest(client: TokenClient, whenRefused: () => void) {
  const sent: string[] = [];
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    tokenProvider: async () => (await client.accessToken()) ?? null,
    onUnauthorized: () => {
      whenRefused();
      return 'retry-once';
    },
    fetch: (input) => {
      sent.push(new Request(input).url);
      return Promise.resolve(new Response(null, { status: UNAUTHORIZED }));
    },
  });
  return { answer: fetch('/items'), sent };
}

const clerkRefusal = () =>
  Object.assign(new Error('Clerk'), {
    clerkError: true,
    status: UNAUTHORIZED,
    errors: [{ code: 'signed_out' }],
  });

async function clerkClient() {
  const sdk = { getToken: () => Promise.resolve<string | null>(currentToken()) };
  const client = new ClerkNativeClient({ storage: lockedStorage(), storageKey: 'clerk.session' });
  client.bind({
    subject: () => 'account-a',
    getToken: () => sdk.getToken(),
    signIn: () => Promise.resolve(true),
    signOut: () => Promise.resolve(),
  });
  await client.initialize();
  return { client, sdk };
}

async function workOsClient() {
  const device = { now: NOW, renew: () => new Response(null, { status: 503 }) };
  const session = {
    subject: 'account-a',
    accessToken: currentToken(),
    refreshToken: 'refresh-1',
    issuedAt: NOW,
    expiresAt: NOW + LIFETIME_SECONDS * 1_000,
  };
  const client = createWorkOsNativeClient(
    {
      issuer: 'https://api.workos.com/',
      clientId: 'client_app',
      redirectUri: 'app://oauth',
      storageKeyPrefix: 'workos-test',
    },
    {
      fetch: () => Promise.resolve(device.renew()),
      now: () => device.now,
      browser: {
        authorize: () => Promise.reject(new Error('nobody signs in here')),
        endSession: () => Promise.resolve(true),
      },
      storage: lockedStorage(new Map([['workos-test.session', JSON.stringify(session)]])),
    },
  );
  await client.initialize();
  const expire = () => {
    device.now = session.expiresAt;
  };
  return { client, device, expire };
}

it('gives the caller the 401 when Clerk ends the session and the device cannot delete it', async () => {
  const { client, sdk } = await clerkClient();
  const { answer, sent } = refusedRequest(client, () => {
    sdk.getToken = () => Promise.reject(clerkRefusal());
  });

  await expect(answer).rejects.toMatchObject({ name: 'HttpError', status: UNAUTHORIZED });
  expect(client.session()).toBeUndefined();
  expect(sent).toHaveLength(1);
});

it('gives the caller a network failure when Clerk does not answer for the replay', async () => {
  const { client, sdk } = await clerkClient();
  const { answer, sent } = refusedRequest(client, () => {
    sdk.getToken = () => Promise.reject(new TypeError('fetch failed'));
  });

  await expect(answer).rejects.toMatchObject({
    name: 'NetworkError',
    cause: { code: 'refresh_failed', retryable: true },
  });
  expect(client.session()?.subject).toBe('account-a');
  expect(sent).toHaveLength(1);
});

it('gives the caller the 401 when WorkOS ends the session and the device cannot delete it', async () => {
  const { client, device, expire } = await workOsClient();
  device.renew = () => Response.json({ error: 'invalid_grant' }, { status: 400 });
  const { answer, sent } = refusedRequest(client, expire);

  await expect(answer).rejects.toMatchObject({ name: 'HttpError', status: UNAUTHORIZED });
  expect(client.session()).toBeUndefined();
  expect(sent).toHaveLength(1);
});

it('gives the caller a network failure when WorkOS does not answer for the replay', async () => {
  const { client, expire } = await workOsClient();
  const { answer, sent } = refusedRequest(client, expire);

  await expect(answer).rejects.toMatchObject({
    name: 'NetworkError',
    cause: { code: 'refresh_failed', retryable: true, status: 503 },
  });
  expect(client.session()?.subject).toBe('account-a');
  expect(sent).toHaveLength(1);
});
