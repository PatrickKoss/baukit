import { createApiFetch } from '@baukit/api-runtime';
import { expect, it } from 'vitest';

import { NativeOidcClient, type FetchPort, type OidcSession } from './index.js';

const ISSUER = 'https://identity.example.test/tenant';
const SESSION_KEY = 'native-test.session';
const UNAUTHORIZED = 401;
const EXPIRED = 950_000;

const accessToken = (issued: number) =>
  `header.${btoa(JSON.stringify({ sub: 'account-a', issued })).replace(/=+$/u, '')}.signature`;
const bearer = (issued: number) => `Bearer ${accessToken(issued)}`;

const discovery = {
  issuer: ISSUER,
  authorization_endpoint: 'https://login.example.test/authorize',
  token_endpoint: 'https://login.example.test/token',
  userinfo_endpoint: 'https://login.example.test/userinfo',
};
const storedSession: OidcSession = {
  subject: 'account-a',
  accessToken: accessToken(1),
  refreshToken: 'refresh-1',
  issuedAt: 0,
  expiresAt: 900_000,
};
const renewal = () =>
  Response.json({ access_token: accessToken(2), refresh_token: 'refresh-2', expires_in: 900 });
const rejection = () => Response.json({ error: 'invalid_grant' }, { status: 400 });

type SubjectSource = 'confirmed profile' | 'sign-in session';

/**
 * An app whose requests carry the tokens of the real client. A session event unsets the confirmed
 * profile until the server has confirmed it for the new token.
 */
function app({
  refresh = renewal,
  serve = () => new Response('{}'),
  bindTo = 'confirmed profile',
  deleteSession = () => Promise.resolve(),
}: {
  readonly refresh?: () => Response | Promise<Response>;
  readonly serve?: (token: string | null) => Response;
  readonly bindTo?: SubjectSource;
  readonly deleteSession?: () => Promise<void>;
} = {}) {
  const stored = new Map([[SESSION_KEY, JSON.stringify(storedSession)]]);
  const clock = { now: 1_000 };
  const identityFetch: FetchPort = async (url) =>
    url.endsWith('/.well-known/openid-configuration') ? Response.json(discovery) : refresh();
  const client = new NativeOidcClient(
    {
      issuer: ISSUER,
      clientId: 'mobile',
      redirectUri: 'product://oauth',
      offlineAccess: true,
      storageKeyPrefix: 'native-test',
    },
    {
      fetch: identityFetch,
      storage: {
        get: (key) => Promise.resolve(stored.get(key) ?? null),
        set: (key, value) => Promise.resolve(void stored.set(key, value)),
        delete: async (key) => {
          await deleteSession();
          stored.delete(key);
        },
      },
      browser: {
        authorize: () => Promise.reject(new Error('nobody signs in here')),
        endSession: () => Promise.resolve(true),
      },
      now: () => clock.now,
    },
  );
  let profile: string | undefined;
  client.subscribe(() => {
    profile = undefined;
  });
  const sent: (string | null)[] = [];
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    sessionSubject: () => (bindTo === 'confirmed profile' ? profile : client.session()?.subject),
    tokenProvider: async () => (await client.accessToken()) ?? null,
    onUnauthorized: async () =>
      (await client.accessToken({ forceRefresh: true })) === undefined ? 'handled' : 'retry-once',
    fetch: (input, init) => {
      const token = new Request(input, init).headers.get('authorization');
      sent.push(token);
      return Promise.resolve(serve(token));
    },
  });
  const restore = async () => {
    await client.initialize();
    profile = 'profile-a';
  };
  const save = () => fetch('/items', { method: 'POST', body: '{}' });
  return { client, clock, restore, save, sent };
}

const refuseFirstToken = (token: string | null) =>
  new Response(null, { status: token === bearer(2) ? 200 : UNAUTHORIZED });

it('sends a save whose token had expired with the renewed token', async () => {
  const { clock, restore, save, sent } = app();
  await restore();
  clock.now = EXPIRED;

  await expect(save()).resolves.toHaveProperty('ok', true);
  expect(sent).toEqual([bearer(2)]);
});

it('repeats a save after a 401 with the renewed token', async () => {
  const { restore, save, sent } = app({ serve: refuseFirstToken });
  await restore();

  await expect(save()).resolves.toHaveProperty('ok', true);
  expect(sent).toEqual([bearer(1), bearer(2)]);
});

it('gives the caller the 401 when the refresh token is rejected', async () => {
  const { client, restore, save, sent } = app({ refresh: rejection, serve: refuseFirstToken });
  await restore();

  await expect(save()).rejects.toMatchObject({ name: 'HttpError', status: UNAUTHORIZED });
  expect(client.session()).toBeUndefined();
  expect(sent).toEqual([bearer(1)]);
});

it('gives the caller the 401 when the ended session cannot be deleted from the device', async () => {
  const { client, restore, save } = app({
    refresh: rejection,
    serve: refuseFirstToken,
    deleteSession: () => Promise.reject(new Error('locked')),
  });
  await restore();

  await expect(save()).rejects.toMatchObject({ name: 'HttpError', status: UNAUTHORIZED });
  expect(client.session()).toBeUndefined();
});

it.each([
  ['answers 503', () => new Response(null, { status: 503 }), 503],
  ['answers 429', () => new Response(null, { status: 429 }), 429],
  ['does not answer', () => Promise.reject(new TypeError('fetch failed')), undefined],
])('gives the caller a network failure when the sign-in service %s', async (_, refresh, status) => {
  const { client, restore, save, sent } = app({ refresh, serve: refuseFirstToken });
  await restore();

  await expect(save()).rejects.toMatchObject({
    name: 'NetworkError',
    aborted: false,
    cause: { code: 'refresh_failed', retryable: true, status },
  });
  expect(client.session()?.subject).toBe('account-a');
  expect(sent).toEqual([bearer(1)]);
});

/** The renewed token is over when the replay asks for it, so the client renews a second time. */
async function appThatSleepsAfterRenewal(
  secondRefresh: () => Response,
  deleteSession?: () => Promise<void>,
) {
  let hasRenewed = false;
  const slept = app({
    refresh: () => {
      if (hasRenewed) return secondRefresh();
      hasRenewed = true;
      return renewal();
    },
    serve: refuseFirstToken,
    bindTo: 'sign-in session',
    ...(deleteSession === undefined ? {} : { deleteSession }),
  });
  await slept.restore();
  slept.client.subscribe((session) => {
    if (session !== undefined) slept.clock.now = EXPIRED;
  });
  return slept;
}

it('gives the caller a network failure when the second renewal, for the replay, answers 503', async () => {
  const { client, save, sent } = await appThatSleepsAfterRenewal(
    () => new Response(null, { status: 503 }),
  );

  await expect(save()).rejects.toMatchObject({
    name: 'NetworkError',
    aborted: false,
    cause: { code: 'refresh_failed', retryable: true, status: 503 },
  });
  expect(client.session()?.subject).toBe('account-a');
  expect(sent).toEqual([bearer(1)]);
});

it('gives the caller the 401 when the session ends during the replay and cannot be deleted', async () => {
  const { client, save, sent } = await appThatSleepsAfterRenewal(rejection, () =>
    Promise.reject(new Error('locked')),
  );

  await expect(save()).rejects.toMatchObject({ name: 'HttpError', status: UNAUTHORIZED });
  expect(client.session()).toBeUndefined();
  expect(sent).toEqual([bearer(1)]);
});

it('sends a save that started before the session was restored', async () => {
  const { client, save, sent } = app({ bindTo: 'sign-in session' });
  expect(client.session()).toBeUndefined();

  await expect(save()).resolves.toHaveProperty('ok', true);
  expect(client.session()?.subject).toBe('account-a');
  expect(sent).toEqual([bearer(1)]);
});
