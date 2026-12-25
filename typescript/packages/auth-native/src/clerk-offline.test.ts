import { unverifiedTokenAccount } from '@baukit/api-runtime';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ClerkNativeClient, type ClerkNativePort } from './clerk.js';
import type { SecureStoragePort } from './index.js';

const KEY = 'clerk.session';

function token(subject = 'user_123', sid = 'sess_abcdefghijklmnop', issuedAt = 100): string {
  const claims = {
    iss: 'https://clerk.example.test',
    sub: subject,
    sid,
    iat: issuedAt,
    exp: issuedAt + 60,
    email: 'person@example.test',
  };
  return `header.${btoa(JSON.stringify(claims)).replace(/=+$/u, '')}.abcdefghijklmnopqrstuvwxyz`;
}

function clerkError(status: number, code: string): Error {
  return Object.assign(new Error('Clerk'), { clerkError: true, status, errors: [{ code }] });
}

function memoryStorage(values = new Map<string, string>()): SecureStoragePort {
  return {
    get: (key) => Promise.resolve(values.get(key) ?? null),
    set: (key, value) => {
      values.set(key, value);
      return Promise.resolve();
    },
    delete: (key) => {
      values.delete(key);
      return Promise.resolve();
    },
  };
}

function port(overrides: Partial<ClerkNativePort> = {}): ClerkNativePort {
  return {
    subject: () => 'user_123',
    getToken: () => Promise.resolve(token()),
    signIn: () => Promise.resolve(true),
    signOut: () => Promise.resolve(),
    ...overrides,
  };
}

function never<T>(): Promise<T> {
  return new Promise(() => undefined);
}

function newClient(values: Map<string, string>): ClerkNativeClient {
  return new ClerkNativeClient({ storage: memoryStorage(values), storageKey: KEY });
}

/** What the device holds after a start with network. */
async function signedInBefore(): Promise<Map<string, string>> {
  const values = new Map<string, string>();
  const client = newClient(values);
  client.bind(port());
  await client.initialize();
  await vi.advanceTimersByTimeAsync(0);
  return values;
}

/** The outcome of a promise after this much time, or `pending`. */
async function after<T>(milliseconds: number, promise: Promise<T>): Promise<unknown> {
  let outcome: unknown = 'pending';
  promise.then(
    (value) => {
      outcome = value;
    },
    (cause: unknown) => {
      outcome = cause;
    },
  );
  await vi.advanceTimersByTimeAsync(milliseconds);
  return outcome;
}

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

describe('a start while the Clerk SDK does not load', () => {
  it('stops waiting after 5 s without a saved session, also without a storage', async () => {
    const client = new ClerkNativeClient();
    const initialized = client.initialize();
    expect(await after(4_999, initialized)).toBe('pending');
    expect(await after(1, initialized)).toBeUndefined();
  });

  it('publishes the session when the SDK loads after the limit', async () => {
    const client = new ClerkNativeClient();
    expect(await after(5_000, client.initialize())).toBeUndefined();
    const changes = vi.fn();
    client.subscribe(changes);
    client.bind(port());
    await vi.advanceTimersByTimeAsync(0);
    expect(changes).toHaveBeenCalledWith(expect.objectContaining({ subject: 'user_123' }));
  });

  it('returns the saved session after 5 s, and at once when the load failed', async () => {
    const values = await signedInBefore();
    const slow = newClient(values).initialize();
    expect(await after(4_999, slow)).toBe('pending');
    expect(await after(1, slow)).toMatchObject({ subject: 'user_123' });

    const client = newClient(values);
    const failed = client.initialize();
    await client.loadFailed(new Error('offline'));
    expect(await after(0, failed)).toMatchObject({ subject: 'user_123' });
  });

  it('never hands out the saved session as an access token', async () => {
    const client = newClient(await signedInBefore());
    await after(5_000, client.initialize());
    expect(client.session()).toBeDefined();
    expect(await after(0, client.accessToken())).toMatchObject({
      code: 'refresh_failed',
      retryable: true,
    });
  });

  it('saves which account it was and no token that a server accepts', async () => {
    const values = await signedInBefore();
    const stored = [...values.values()].join();
    expect(stored).not.toContain('abcdefghijklmnopqrstuvwxyz');
    expect(atob(stored.split('.')[1] ?? '')).not.toContain('person@example.test');
    const client = newClient(values);
    await after(5_000, client.initialize());
    const saved = client.session()?.accessToken ?? '';
    expect(saved).not.toBe(token());
    expect(unverifiedTokenAccount(saved)).toEqual(unverifiedTokenAccount(token()));
  });

  it('stays signed in when the person signs out and Clerk cannot be asked', async () => {
    const client = newClient(await signedInBefore());
    await after(5_000, client.initialize());
    expect(await after(0, client.signOut())).toEqual({ providerLogout: 'failed' });
    expect(client.session()?.subject).toBe('user_123');
  });

  it('ignores a saved text that names no account', async () => {
    const client = newClient(new Map([[KEY, 'broken']]));
    expect(await after(5_000, client.initialize())).toBeUndefined();
  });
});

describe('a start while Clerk does not hand out a token', () => {
  it.each([
    { what: 'does not answer', getToken: () => never<string>() },
    { what: 'fails', getToken: () => Promise.reject(new Error('network')) },
    { what: 'answers 503', getToken: () => Promise.reject(clerkError(503, 'unavailable')) },
    {
      what: 'is replaced by a page with 401',
      getToken: () => Promise.reject(Object.assign(new Error('page'), { status: 401 })),
    },
    { what: 'refuses the caller', getToken: () => Promise.reject(clerkError(403, 'blocked')) },
  ])('returns the saved session when Clerk $what', async ({ getToken }) => {
    const values = await signedInBefore();
    const client = newClient(values);
    const expired = vi.fn();
    client.subscribeSessionExpired(expired);
    client.bind(port({ getToken }));
    expect(await after(5_000, client.initialize())).toMatchObject({ subject: 'user_123' });
    expect(values.size).toBe(1);
    expect(expired).not.toHaveBeenCalled();
  });

  it('fails a token request after 15 s in a way that callers retry', async () => {
    const client = new ClerkNativeClient();
    client.bind(port({ getToken: () => never() }));
    expect(await after(15_000, client.accessToken())).toMatchObject({
      code: 'refresh_failed',
      retryable: true,
    });
  });

  it('does not open the saved session of another account', async () => {
    const values = await signedInBefore();
    const client = newClient(values);
    client.bind(port({ subject: () => 'user_456', getToken: () => never() }));
    expect(await after(5_000, client.initialize())).toBeUndefined();
    expect(values.size).toBe(0);
  });
});

describe('the saved session once Clerk answers', () => {
  async function openedOffline() {
    const values = await signedInBefore();
    const client = newClient(values);
    await after(5_000, client.initialize());
    const expired = vi.fn();
    client.subscribeSessionExpired(expired);
    return { values, client, expired };
  }

  it('is replaced by a fresh session', async () => {
    const { client, expired } = await openedOffline();
    const fresh = token('user_123', 'sess_abcdefghijklmnop', 900);
    client.bind(port({ getToken: () => Promise.resolve(fresh) }));
    await vi.advanceTimersByTimeAsync(0);
    expect(client.session()?.accessToken).toBe(fresh);
    expect(expired).not.toHaveBeenCalled();
  });

  it.each([
    {
      what: 'the SDK loaded without a user',
      answer: (client: ClerkNativeClient) => {
        client.bind(port({ subject: () => undefined }));
      },
    },
    ...[
      clerkError(401, 'authentication_invalid'),
      clerkError(401, 'signed_out'),
      clerkError(404, 'resource_not_found'),
    ].map((cause) => ({
      what: `the token request got ${JSON.stringify(cause)}`,
      answer: (client: ClerkNativeClient) => {
        client.bind(port({ getToken: () => Promise.reject(cause) }));
      },
    })),
    {
      what: 'the SDK load got a refusal',
      answer: (client: ClerkNativeClient) => {
        void client.loadFailed(clerkError(401, 'authentication_invalid'));
      },
    },
  ])('ends when $what', async ({ answer }) => {
    const { values, client, expired } = await openedOffline();
    answer(client);
    await vi.advanceTimersByTimeAsync(0);
    expect(client.session()).toBeUndefined();
    expect(values.size).toBe(0);
    expect(expired).toHaveBeenCalledExactlyOnceWith({
      type: 'session-expired',
      reason: 'refresh_rejected',
    });
  });

  it.each([
    new SyntaxError('Unexpected token <'),
    Object.assign(new Error('page'), { status: 403 }),
    clerkError(403, 'blocked'),
    clerkError(401, 'dev_browser_unauthenticated'),
    clerkError(404, 'resource_not_found'),
    clerkError(503, 'signed_out'),
  ])('stays when the SDK load failed with %o', async (cause) => {
    const { values, client, expired } = await openedOffline();
    await client.loadFailed(cause);
    expect(client.session()?.subject).toBe('user_123');
    expect(values.size).toBe(1);
    expect(expired).not.toHaveBeenCalled();
  });

  it('does not open after a refusal that came before the limit', async () => {
    const values = await signedInBefore();
    const client = newClient(values);
    const initialized = client.initialize();
    await client.loadFailed(clerkError(401, 'signed_out'));
    expect(await after(0, initialized)).toBeUndefined();
    expect(values.size).toBe(0);
  });
});

describe('the saved session is erased', () => {
  async function live() {
    const values = new Map<string, string>();
    const client = newClient(values);
    client.bind(port());
    await client.initialize();
    await vi.advanceTimersByTimeAsync(0);
    expect(values.size).toBe(1);
    return { values, client };
  }

  it.each([
    { what: 'a sign-out', end: (client: ClerkNativeClient) => client.signOut() },
    { what: 'a local clearing', end: (client: ClerkNativeClient) => client.clearSession() },
    {
      what: 'the deletion of the account',
      end: (client: ClerkNativeClient) =>
        client.clearSession({ reason: 'profile_erased', erased: { profileId: 'profile' } }),
    },
  ])('by $what', async ({ end }) => {
    const { values, client } = await live();
    await end(client);
    expect(values.size).toBe(0);
    expect(await after(5_000, newClient(values).initialize())).toBeUndefined();
  });

  it('by the next account', async () => {
    const { values, client } = await live();
    client.bind(
      port({
        subject: () => 'user_456',
        getToken: () => Promise.resolve(token('user_456', 'sess_bbbbbbbbbbbbbbbb')),
      }),
    );
    await client.signIn();
    await vi.advanceTimersByTimeAsync(0);
    expect(values.size).toBe(1);
    expect(await after(5_000, newClient(values).initialize())).toMatchObject({
      subject: 'user_456',
    });
  });

  it('also when a slow save is still running', async () => {
    const values = new Map<string, string>();
    const storage = memoryStorage(values);
    const client = new ClerkNativeClient({
      storage: {
        ...storage,
        set: async (key, value) => {
          await new Promise((resolve) => setTimeout(resolve, 100));
          await storage.set(key, value);
        },
      },
      storageKey: KEY,
    });
    client.bind(port());
    await client.initialize();
    expect(await after(200, client.clearSession())).toBeUndefined();
    expect(values.size).toBe(0);
  });

  it('or says that the device could not erase it', async () => {
    const values = new Map<string, string>();
    const client = new ClerkNativeClient({
      storage: { ...memoryStorage(values), delete: () => Promise.reject(new Error('locked')) },
      storageKey: KEY,
    });
    client.bind(port());
    await client.initialize();
    const expired = vi.fn();
    client.subscribeSessionExpired(expired);
    await expect(
      client.clearSession({ reason: 'profile_erased', erased: { profileId: 'profile' } }),
    ).rejects.toMatchObject({
      code: 'storage_failed',
    });
    expect(client.session()).toBeUndefined();
    expect(expired).toHaveBeenCalledTimes(1);
  });
});
