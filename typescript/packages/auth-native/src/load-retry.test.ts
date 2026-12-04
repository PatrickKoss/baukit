import { describe, expect, it, vi } from 'vitest';

import {
  NativeOidcClient,
  type FetchPort,
  type NativeTokenProtocol,
  type OidcProviderMetadata,
} from './index.js';

const ISSUER = 'https://identity.example.test/tenant';
const OFFLINE = new TypeError('offline');
const METADATA: OidcProviderMetadata = {
  issuer: ISSUER,
  authorizationEndpoint: 'https://login.example.test/authorize',
  tokenEndpoint: 'https://login.example.test/token',
  userInfoEndpoint: 'https://login.example.test/userinfo',
};

function discoveryResponse(): Response {
  return new Response(
    JSON.stringify({
      issuer: ISSUER,
      authorization_endpoint: METADATA.authorizationEndpoint,
      token_endpoint: METADATA.tokenEndpoint,
      userinfo_endpoint: METADATA.userInfoEndpoint,
    }),
    { headers: { 'content-type': 'application/json' } },
  );
}

function harness(protocol?: NativeTokenProtocol) {
  const fetch = vi.fn<FetchPort>(() => Promise.resolve(discoveryResponse()));
  const read = vi.fn<(key: string) => Promise<string | null>>(() => Promise.resolve(null));
  const client = new NativeOidcClient(
    { issuer: ISSUER, clientId: 'mobile', redirectUri: 'product://oauth' },
    {
      fetch,
      storage: { get: read, set: () => Promise.resolve(), delete: () => Promise.resolve() },
      browser: {
        authorize: () => Promise.resolve({ type: 'cancel' }),
        endSession: () => Promise.resolve(true),
      },
      now: () => 1_000,
      ...(protocol === undefined ? {} : { protocol }),
    },
  );
  return { client, fetch, read };
}

const CASES = [
  {
    name: 'secure storage',
    create: () => {
      const { client, read } = harness();
      return { load: (): Promise<unknown> => client.initialize(), attempts: read };
    },
  },
  {
    name: 'OIDC discovery',
    create: () => {
      const { client, fetch } = harness();
      return { load: (): Promise<unknown> => client.discover(), attempts: fetch };
    },
  },
  {
    name: 'provider protocol discovery',
    create: () => {
      const discover = vi.fn(() => Promise.resolve(METADATA));
      const { client } = harness({
        discover,
        exchange: () => Promise.reject(OFFLINE),
        subject: () => Promise.reject(OFFLINE),
      });
      return { load: (): Promise<unknown> => client.discover(), attempts: discover };
    },
  },
];

describe.each(CASES)('$name', ({ create }) => {
  it('starts one new shared attempt after a failed one', async () => {
    const { load, attempts } = create();
    attempts.mockRejectedValueOnce(OFFLINE);
    const failed = await Promise.allSettled([load(), load()]);
    expect(failed.map(({ status }) => status)).toEqual(['rejected', 'rejected']);
    expect(attempts).toHaveBeenCalledTimes(1);

    await Promise.all([load(), load()]);
    await load();
    expect(attempts).toHaveBeenCalledTimes(2);
  });

  it('keeps the newer attempt when several callers retry the same failure', async () => {
    const { load, attempts } = create();
    attempts.mockRejectedValueOnce(OFFLINE);
    const retry = () => load().catch(() => load());
    await Promise.all([retry(), retry(), retry()]);
    expect(attempts).toHaveBeenCalledTimes(2);
  });
});

describe('NativeOidcClient', () => {
  it('signs in after the first storage read and the first discovery failed', async () => {
    const { client, fetch, read } = harness();
    read.mockRejectedValueOnce(new Error('keychain locked'));
    fetch.mockRejectedValueOnce(OFFLINE);
    await expect(client.signIn()).rejects.toMatchObject({ code: 'storage_failed' });
    await expect(client.signIn()).rejects.toMatchObject({ code: 'discovery_failed' });
    await expect(client.signIn()).resolves.toEqual({ status: 'cancelled', reason: 'cancel' });
  });
});
