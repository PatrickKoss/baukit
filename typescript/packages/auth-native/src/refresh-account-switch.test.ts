import { describe, expect, it, vi } from 'vitest';

import { NativeOidcClient, type FetchPort, type OidcSession } from './index.js';

const ISSUER = 'https://identity.example.test/tenant';
const SESSION_KEY = 'native-test.session';
const NOW = 1_000;

const discovery = {
  issuer: ISSUER,
  authorization_endpoint: 'https://login.example.test/authorize',
  token_endpoint: 'https://login.example.test/token',
  userinfo_endpoint: 'https://login.example.test/userinfo',
};

const sessionOfA: OidcSession = {
  subject: 'account-a',
  accessToken: 'a.1',
  refreshToken: 'refresh-a',
  issuedAt: 0,
  expiresAt: 500,
};

/** A client signed in as `account-a` whose provider answers each refresh when the test says so. */
async function signedInAsA(nextSubject = 'account-b') {
  const stored = new Map([[SESSION_KEY, JSON.stringify(sessionOfA)]]);
  const refreshes = new Map<string, (response: Response) => void>();
  const fetch: FetchPort = (url, init) => {
    if (url.endsWith('/.well-known/openid-configuration')) {
      return Promise.resolve(Response.json(discovery));
    }
    if (url === discovery.userinfo_endpoint) {
      return Promise.resolve(Response.json({ sub: nextSubject }));
    }
    const refreshToken = (init?.body as URLSearchParams).get('refresh_token');
    if (refreshToken === null) {
      return Promise.resolve(
        Response.json({ access_token: 'b.1', refresh_token: 'refresh-b', expires_in: 600 }),
      );
    }
    return new Promise((resolve) => refreshes.set(refreshToken, resolve));
  };
  const client = new NativeOidcClient(
    {
      issuer: ISSUER,
      clientId: 'mobile',
      redirectUri: 'product://oauth',
      offlineAccess: true,
      storageKeyPrefix: 'native-test',
    },
    {
      fetch,
      storage: {
        get: (key) => Promise.resolve(stored.get(key) ?? null),
        set: (key, value) => Promise.resolve(void stored.set(key, value)),
        delete: (key) => Promise.resolve(void stored.delete(key)),
      },
      browser: {
        authorize: () =>
          Promise.resolve({
            type: 'success',
            code: 'code',
            codeVerifier: 'v',
            state: 's',
            expectedState: 's',
          }),
        endSession: () => Promise.resolve(true),
      },
      now: () => NOW,
    },
  );
  await client.initialize();
  const answerRefresh = async (refreshToken: string, response: Response) => {
    await vi.waitFor(() => {
      expect(refreshes.has(refreshToken)).toBe(true);
    });
    refreshes.get(refreshToken)?.(response);
  };
  return { client, refreshes, answerRefresh };
}

const refreshed = (account: string) =>
  Response.json({ access_token: `${account}.2`, expires_in: 600 });
const rejected = () => Response.json({ error: 'invalid_grant' }, { status: 400 });

describe('NativeOidcClient refresh during an account switch', () => {
  it.each([
    ['succeeds', () => refreshed('a')],
    ['is rejected', rejected],
  ])('gives no token to the old account when its refresh %s', async (_outcome, answer) => {
    const { client, refreshes, answerRefresh } = await signedInAsA();
    const asked = client.accessToken({ forceRefresh: true });
    await vi.waitFor(() => {
      expect(refreshes.has('refresh-a')).toBe(true);
    });
    await client.signIn();
    await answerRefresh('refresh-a', answer());

    await expect(asked).resolves.toBeUndefined();
    expect(client.session()).toMatchObject({ subject: 'account-b', accessToken: 'b.1' });
  });

  it('refreshes the new account without waiting for the refresh of the old one', async () => {
    const { client, answerRefresh } = await signedInAsA();
    const askedByA = client.accessToken({ forceRefresh: true });
    await client.signIn();
    const askedByB = client.accessToken({ forceRefresh: true });
    await answerRefresh('refresh-b', refreshed('b'));

    await expect(askedByB).resolves.toBe('b.2');
    await answerRefresh('refresh-a', refreshed('a'));
    await expect(askedByA).resolves.toBeUndefined();
    expect(client.session()).toMatchObject({ subject: 'account-b', accessToken: 'b.2' });
  });

  it.each([
    ['succeeds', () => refreshed('a')],
    ['is rejected', rejected],
  ])('keeps a new sign-in of the same account when the old refresh %s', async (_name, answer) => {
    const { client, refreshes, answerRefresh } = await signedInAsA('account-a');
    const asked = client.accessToken({ forceRefresh: true });
    await vi.waitFor(() => {
      expect(refreshes.has('refresh-a')).toBe(true);
    });
    await client.signIn();
    await answerRefresh('refresh-a', answer());
    await asked;

    expect(client.session()).toMatchObject({ subject: 'account-a', accessToken: 'b.1' });
    void client.accessToken({ forceRefresh: true });
    await vi.waitFor(() => {
      expect(refreshes.has('refresh-b')).toBe(true);
    });
    expect([...refreshes.keys()]).toEqual(['refresh-a', 'refresh-b']);
  });

  it('names the erased profile in the session event', async () => {
    const { client } = await signedInAsA();
    const expired = vi.fn();
    client.subscribeSessionExpired(expired);
    const erased = { profileId: 'profile-a' };

    await client.clearSession({ reason: 'profile_erased', erased });

    expect(expired).toHaveBeenCalledWith({
      type: 'session-expired',
      reason: 'profile_erased',
      erased,
    });
  });
});
