import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { NativeOidcClient, type FetchPort, type NativeOidcEnvironment } from './index.js';
import { createWorkOsNativeClient } from './workos.js';

const ISSUER = 'https://identity.example.test/tenant';
const DISCOVERY = `${ISSUER}/.well-known/openid-configuration`;
const CONFIG = {
  issuer: ISSUER,
  clientId: 'mobile',
  redirectUri: 'product://oauth',
  storageKeyPrefix: 'native-test',
  refreshOnRestore: false,
};
const SESSION = {
  subject: 'user',
  accessToken: 'access-1',
  refreshToken: 'refresh-1',
  issuedAt: 0,
  expiresAt: 500,
};
const ACCESS_TOKEN = `header.${btoa(JSON.stringify({ sub: 'user', exp: 4_000_000_000 }))}.signature`;

const never = () => new Promise<never>(() => undefined);
const json = (body: unknown) => new Response(JSON.stringify(body));
const hangingBody = () => new Response(new ReadableStream());

function answer(url: string): Response {
  return url === DISCOVERY
    ? json({
        issuer: ISSUER,
        authorization_endpoint: `${ISSUER}/authorize`,
        token_endpoint: `${ISSUER}/token`,
        userinfo_endpoint: `${ISSUER}/userinfo`,
      })
    : json({ access_token: ACCESS_TOKEN, refresh_token: 'refresh-2', expires_in: 600 });
}

function environment(fetch: FetchPort, session: object = SESSION): NativeOidcEnvironment {
  const values = new Map([['native-test.session', JSON.stringify(session)]]);
  return {
    fetch,
    now: () => 1_000,
    browser: { authorize: never, endSession: () => Promise.resolve(true) },
    storage: {
      get: (key) => Promise.resolve(values.get(key) ?? null),
      set: (key, value) => {
        values.set(key, value);
        return Promise.resolve();
      },
      delete: (key) => {
        values.delete(key);
        return Promise.resolve();
      },
    },
  };
}

/** Hangs the first request that `stuck` names, and answers every other one. */
function fetchThatHangsOnce(stuck: (url: string) => boolean, hang: () => Promise<Response>) {
  let hung = false;
  return vi.fn<FetchPort>((url) => {
    if (hung || !stuck(url)) return Promise.resolve(answer(url));
    hung = true;
    return hang();
  });
}

describe('a provider that stops answering', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  const oidc = (env: NativeOidcEnvironment) => new NativeOidcClient(CONFIG, env);
  const workos = (env: NativeOidcEnvironment) => createWorkOsNativeClient(CONFIG, env);
  const isDiscovery = (url: string) => url === DISCOVERY;
  const isToken = (url: string) => url !== DISCOVERY;

  it.each([
    ['discovery', oidc, isDiscovery, never],
    ['the discovery body', oidc, isDiscovery, () => Promise.resolve(hangingBody())],
    ['the token request', oidc, isToken, never],
    ['the token body', oidc, isToken, () => Promise.resolve(hangingBody())],
    ['the WorkOS token request', workos, isToken, never],
    ['the WorkOS token body', workos, isToken, () => Promise.resolve(hangingBody())],
  ])('fails %s as retryable and refreshes on the next call', async (_name, create, stuck, hang) => {
    const client = create(environment(fetchThatHangsOnce(stuck, hang)));
    const failure = expect(client.accessToken()).rejects.toMatchObject({
      code: 'refresh_failed',
      retryable: true,
    });
    await vi.advanceTimersByTimeAsync(15_000);
    await failure;

    expect(client.session()?.refreshToken).toBe('refresh-1');
    await expect(client.accessToken()).resolves.toBe(ACCESS_TOKEN);
  });

  it('aborts the request and serves a token that is still valid', async () => {
    const fetch = fetchThatHangsOnce(isToken, never);
    const client = oidc(environment(fetch, { ...SESSION, expiresAt: 20_000, issuedAt: -600_000 }));
    const token = client.accessToken();
    await vi.advanceTimersByTimeAsync(15_000);

    await expect(token).resolves.toBe('access-1');
    expect(fetch.mock.lastCall?.[1]?.signal?.aborted).toBe(true);
    expect(vi.getTimerCount()).toBe(0);
  });
});
