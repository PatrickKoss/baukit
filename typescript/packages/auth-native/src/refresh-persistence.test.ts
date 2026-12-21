import { describe, expect, it, vi } from 'vitest';

import { NativeOidcClient, type FetchPort, type SecureStoragePort } from './index.js';

const ISSUER = 'https://identity.example.test/tenant';
const SESSION_KEY = 'native-test.session';

class FlakyStorage implements SecureStoragePort {
  public readonly values = new Map<string, string>();
  public failNextSet = false;
  public failDelete = false;
  public slowSet: Promise<void> | undefined;

  public get(key: string): Promise<string | null> {
    return Promise.resolve(this.values.get(key) ?? null);
  }

  public async set(key: string, value: string): Promise<void> {
    await this.slowSet;
    if (this.failNextSet) {
      this.failNextSet = false;
      throw new Error('keychain locked');
    }
    this.values.set(key, value);
  }

  public delete(key: string): Promise<void> {
    if (this.failDelete) return Promise.reject(new Error('keychain locked'));
    this.values.delete(key);
    return Promise.resolve();
  }
}

function json(body: unknown): Response {
  return new Response(JSON.stringify(body), { headers: { 'content-type': 'application/json' } });
}

function storageWithExpiredSession(): FlakyStorage {
  const storage = new FlakyStorage();
  storage.values.set(
    SESSION_KEY,
    JSON.stringify({
      subject: 'user',
      accessToken: 'expired-access',
      refreshToken: 'refresh-1',
      issuedAt: 0,
      expiresAt: 500,
    }),
  );
  return storage;
}

function harness(storage = storageWithExpiredSession()) {
  const tokenCalls: string[] = [];
  const fetch: FetchPort = (url, init) => {
    if (url.endsWith('/.well-known/openid-configuration')) {
      return Promise.resolve(
        json({
          issuer: ISSUER,
          authorization_endpoint: 'https://login.example.test/authorize',
          token_endpoint: 'https://login.example.test/token',
          userinfo_endpoint: 'https://login.example.test/userinfo',
        }),
      );
    }
    tokenCalls.push((init?.body as URLSearchParams).get('refresh_token') ?? '');
    return Promise.resolve(
      json({ access_token: 'access-2', refresh_token: 'refresh-2', expires_in: 600 }),
    );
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
      storage,
      browser: {
        authorize: () => Promise.reject(new Error('unused')),
        endSession: () => Promise.resolve(true),
      },
      now: () => 1_000,
    },
  );
  return { client, storage, tokenCalls };
}

describe('NativeOidcClient refresh persistence', () => {
  it('keeps the rotated token in memory when storing it fails', async () => {
    const { client, storage, tokenCalls } = harness();
    await client.initialize();
    storage.failNextSet = true;
    await expect(client.accessToken()).rejects.toMatchObject({ code: 'storage_failed' });
    await expect(client.accessToken({ forceRefresh: true })).resolves.toBe('access-2');
    expect(tokenCalls).toEqual(['refresh-1', 'refresh-2']);
  });

  it('stays signed in when the stored session cannot be deleted at sign-out', async () => {
    const { client, storage } = harness();
    await client.accessToken();
    storage.failDelete = true;

    await expect(client.signOut()).rejects.toMatchObject({ code: 'storage_failed' });

    expect(client.session()?.subject).toBe('user');
    expect((await harness(storage).client.initialize())?.subject).toBe('user');

    storage.failDelete = false;
    await expect(client.signOut()).resolves.toEqual({ providerLogout: 'unavailable' });
    expect(client.session()).toBeUndefined();
    await expect(harness(storage).client.initialize()).resolves.toBeUndefined();
  });

  it('stays signed out when the session is cleared while it loads', async () => {
    const { client } = harness();
    const loading = client.initialize();
    await client.clearSession();

    await expect(loading).resolves.toBeUndefined();
    expect(client.session()).toBeUndefined();
    await expect(client.accessToken()).resolves.toBeUndefined();
  });

  it('keeps a sign-out when the write of a running refresh finishes late', async () => {
    const { client, storage } = harness();
    await client.initialize();
    let finishWrite: () => void = () => undefined;
    storage.slowSet = new Promise((resolve) => {
      finishWrite = resolve;
    });
    const refreshing = client.accessToken();
    await vi.waitFor(() => {
      expect(client.session()?.refreshToken).toBe('refresh-2');
    });
    const signingOut = client.signOut();
    await new Promise((resolve) => setTimeout(resolve, 0));
    finishWrite();
    await Promise.all([refreshing, signingOut]);

    expect(storage.values.has(SESSION_KEY)).toBe(false);
    const restarted = harness(storage).client;
    await expect(restarted.initialize()).resolves.toBeUndefined();
  });
});
