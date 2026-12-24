import { describe, expect, it, vi } from 'vitest';
import { ClerkNativeClient } from './clerk.js';
import { createWorkOsNativeClient, tokenTiming } from './workos.js';
import type { NativeOidcEnvironment } from './index.js';

function token(subject = 'user_123', expires = 300, sid = 'session_123'): string {
  return `header.${btoa(JSON.stringify({ sub: subject, exp: expires, sid }))}.signature`;
}

function requestPayload(body: BodyInit | null | undefined): unknown {
  if (typeof body !== 'string') throw new Error('Expected JSON request body');
  return JSON.parse(body);
}

it('rejects missing and malformed scheduling claims without exposing token text', () => {
  for (const value of [
    'secret',
    'header.invalid.signature',
    `header.${btoa('{"sub":false,"exp":30}')}.signature`,
  ])
    expect(() => tokenTiming(value)).toThrow(
      'The sign-in service returned an invalid token response.',
    );
});

describe('Clerk native contract', () => {
  it('stays signed in when Clerk does not end the session, and signs out on the next try', async () => {
    const signOut = vi.fn<() => Promise<void>>().mockRejectedValueOnce(new Error('503'));
    const port = {
      subject: () => 'user_123',
      getToken: () => Promise.resolve(token()),
      signIn: () => Promise.resolve(true),
      signOut,
    };
    const client = new ClerkNativeClient();
    client.bind(port);
    await client.initialize();
    const changes = vi.fn();
    client.subscribe(changes);

    expect(await client.signOut()).toEqual({ providerLogout: 'failed' });

    expect(client.session()?.subject).toBe('user_123');
    expect(await client.accessToken()).toBe(token());
    expect(changes).not.toHaveBeenCalled();
    const restarted = new ClerkNativeClient();
    restarted.bind(port);
    expect((await restarted.initialize())?.subject).toBe('user_123');

    signOut.mockResolvedValueOnce();
    expect(await client.signOut()).toEqual({ providerLogout: 'completed' });
    expect(client.session()).toBeUndefined();
    expect(changes).toHaveBeenCalledWith(undefined);
  });
  it('records the token receipt time in the session', async () => {
    vi.useFakeTimers();
    vi.setSystemTime(1_000);
    try {
      const client = new ClerkNativeClient();
      client.bind({
        subject: () => 'user_123',
        getToken: () => Promise.resolve(token()),
        signIn: () => Promise.resolve(true),
        signOut: () => Promise.resolve(),
      });

      await expect(client.initialize()).resolves.toMatchObject({
        issuedAt: 1_000,
        expiresAt: 300_000,
      });
    } finally {
      vi.useRealTimers();
    }
  });

  it('waits for the SDK bridge, refreshes, emits expiry and signs out', async () => {
    const client = new ClerkNativeClient();
    const initialize = client.initialize();
    const getToken = vi
      .fn<(skipCache: boolean) => Promise<string | null>>()
      .mockResolvedValue(token());
    const signOut = vi.fn<() => Promise<void>>().mockResolvedValue();
    client.bind({
      subject: () => 'user_123',
      getToken,
      signIn: () => Promise.resolve(true),
      signOut,
    });
    expect((await initialize)?.subject).toBe('user_123');
    const changes = vi.fn();
    const expired = vi.fn();
    client.subscribe(changes);
    client.subscribeSessionExpired(expired);
    expect(await client.signIn()).toEqual({ status: 'success', subject: 'user_123' });
    expect(getToken).toHaveBeenLastCalledWith(true);
    getToken.mockResolvedValue(null);
    expect(await client.accessToken()).toBeUndefined();
    expect(changes).toHaveBeenCalledWith(undefined);
    expect(expired).toHaveBeenCalledWith({ type: 'session-expired', reason: 'refresh_rejected' });
    expect(await client.signOut()).toEqual({ providerLogout: 'completed' });
    expect(signOut).toHaveBeenCalledTimes(1);
  });
  it('handles cancellation, subject mismatch and logout failure', async () => {
    const client = new ClerkNativeClient();
    const getToken = vi.fn<() => Promise<string | null>>().mockResolvedValue(token('another_user'));
    client.bind({
      subject: () => 'user_123',
      getToken,
      signIn: () => Promise.resolve(false),
      signOut: () => Promise.reject(new Error('network')),
    });
    expect(await client.signIn()).toEqual({ status: 'cancelled', reason: 'cancel' });
    await expect(client.initialize()).rejects.toMatchObject({ code: 'invalid_token_response' });
    expect(await client.signOut()).toEqual({ providerLogout: 'failed' });
    expect(client.session()).toBeUndefined();
  });
});

it('uses WorkOS public-client PKCE, JSON exchange, refresh rotation and session logout', async () => {
  const values = new Map<string, string>();
  let now = 1000;
  const authorize = vi.fn<NativeOidcEnvironment['browser']['authorize']>().mockResolvedValue({
    type: 'success',
    code: 'code_123',
    state: 'state',
    expectedState: 'state',
    codeVerifier: 'verifier',
  });
  const endSession = vi
    .fn<NativeOidcEnvironment['browser']['endSession']>()
    .mockImplementation(() => {
      expect([...values.keys()].some((key) => key.endsWith('.session'))).toBe(false);
      return Promise.resolve(true);
    });
  const fetch = vi
    .fn<NativeOidcEnvironment['fetch']>()
    .mockResolvedValueOnce(
      new Response(JSON.stringify({ access_token: token(), refresh_token: 'refresh_1' })),
    )
    .mockResolvedValueOnce(
      new Response(
        JSON.stringify({ access_token: token('user_123', 600), refresh_token: 'refresh_2' }),
      ),
    );
  const environment: NativeOidcEnvironment = {
    fetch,
    now: () => now,
    browser: { authorize, endSession },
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
  const client = createWorkOsNativeClient(
    {
      issuer: 'https://api.workos.com/',
      clientId: 'client_app',
      redirectUri: 'app://oauth',
      offlineAccess: true,
    },
    environment,
  );
  expect(await client.signIn()).toEqual({ status: 'success', subject: 'user_123' });
  expect(authorize).toHaveBeenCalledWith(
    expect.objectContaining({
      authorizationEndpoint: 'https://api.workos.com/user_management/authorize?provider=authkit',
      clientId: 'client_app',
    }),
  );
  expect(fetch.mock.calls[0]?.[0]).toBe('https://api.workos.com/user_management/authenticate');
  expect(requestPayload(fetch.mock.calls[0]?.[1]?.body)).toEqual({
    grant_type: 'authorization_code',
    client_id: 'client_app',
    code: 'code_123',
    redirect_uri: 'app://oauth',
    code_verifier: 'verifier',
  });
  now = 290000;
  expect(await client.accessToken()).toBe(token('user_123', 600));
  expect(client.session()?.refreshToken).toBe('refresh_2');
  expect(requestPayload(fetch.mock.calls[1]?.[1]?.body)).toEqual({
    grant_type: 'refresh_token',
    client_id: 'client_app',
    refresh_token: 'refresh_1',
  });
  expect(await client.signOut()).toEqual({ providerLogout: 'completed' });
  expect(endSession).toHaveBeenCalledWith({
    url: 'https://api.workos.com/user_management/sessions/logout?session_id=session_123&return_to=app%3A%2F%2Foauth',
    redirectUri: 'app://oauth',
  });
});

describe('Clerk native local clearing', () => {
  function heldToken() {
    let answer: (value: string | null) => void = () => undefined;
    const getToken = vi.fn<() => Promise<string | null>>().mockResolvedValue(token());
    const client = new ClerkNativeClient();
    client.bind({
      subject: () => 'user_123',
      getToken,
      signIn: () => Promise.resolve(true),
      signOut: () => Promise.resolve(),
    });
    const hold = () => {
      getToken.mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            answer = resolve;
          }),
      );
      return client.accessToken({ forceRefresh: true });
    };
    return {
      client,
      hold,
      answer: (value: string | null) => {
        answer(value);
      },
    };
  }

  it.each([
    ['a sign-out', (client: ClerkNativeClient) => client.signOut()],
    [
      'an erasure',
      (client: ClerkNativeClient) =>
        client.clearSession({ reason: 'profile_erased', erased: { profileId: 'profile' } }),
    ],
  ])('drops a token that arrives after %s', async (_name, end) => {
    const { client, hold, answer } = heldToken();
    await client.initialize();
    const late = hold();
    await Promise.resolve();
    await end(client);
    const changes = vi.fn();
    client.subscribe(changes);
    answer(token('user_123', 600));

    await expect(late).resolves.toBeUndefined();
    expect(client.session()).toBeUndefined();
    expect(changes).not.toHaveBeenCalled();
  });

  it.each([null, token('user_123', 600)])(
    'keeps a new sign-in when the previous session answers late',
    async (lateToken) => {
      const { client, hold, answer } = heldToken();
      await client.initialize();
      const late = hold();
      await Promise.resolve();
      await client.signOut();
      await client.signIn();
      const signedIn = client.session();
      const expired = vi.fn();
      client.subscribeSessionExpired(expired);
      answer(lateToken);

      await expect(late).resolves.toBeUndefined();
      expect(signedIn).toBeDefined();
      expect(client.session()).toBe(signedIn);
      expect(expired).not.toHaveBeenCalled();
    },
  );

  it.each([undefined, 'profile_erased'] as const)(
    'clears with reason %s and isolates expiry listeners',
    async (reason) => {
      const client = new ClerkNativeClient();
      client.bind({
        subject: () => 'user_123',
        getToken: () => Promise.resolve(token()),
        signIn: () => Promise.resolve(true),
        signOut: () => Promise.resolve(),
      });
      await client.initialize();
      const erased = { profileId: 'profile' };
      const throwing = vi.fn(() => {
        throw new Error('observer');
      });
      const expired = vi.fn();
      client.subscribeSessionExpired(throwing);
      client.subscribeSessionExpired(expired);
      await expect(
        client.clearSession(reason === undefined ? undefined : { reason, erased }),
      ).resolves.toBeUndefined();
      expect(client.session()).toBeUndefined();
      expect(await client.accessToken()).toBeUndefined();
      expect(expired).toHaveBeenCalledTimes(reason === undefined ? 0 : 1);
      expect(throwing).toHaveBeenCalledTimes(reason === undefined ? 0 : 1);
      if (reason !== undefined)
        expect(expired).toHaveBeenCalledWith({ type: 'session-expired', reason, erased });
    },
  );
});

it('persists WorkOS fresh authentication across erasure, reload, failed exchange and success', async () => {
  const values = new Map<string, string>();
  const authorize = vi.fn<NativeOidcEnvironment['browser']['authorize']>().mockResolvedValue({
    type: 'success',
    code: 'code_123',
    state: 'state',
    expectedState: 'state',
    codeVerifier: 'verifier',
  });
  const fetch = vi
    .fn<NativeOidcEnvironment['fetch']>()
    .mockImplementation(() =>
      Promise.resolve(
        new Response(JSON.stringify({ access_token: token(), refresh_token: 'refresh_1' })),
      ),
    );
  const environment: NativeOidcEnvironment = {
    fetch,
    now: () => 1000,
    browser: { authorize, endSession: () => Promise.resolve(true) },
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
  const config = {
    issuer: 'https://api.workos.com/',
    clientId: 'client_app',
    redirectUri: 'app://oauth',
    storageKeyPrefix: 'workos-test',
  };
  const client = createWorkOsNativeClient(config, environment);
  await client.signIn();
  const expired = vi.fn();
  client.subscribeSessionExpired(() => {
    throw new Error('observer');
  });
  client.subscribeSessionExpired(expired);
  await client.clearSession();
  expect(expired).not.toHaveBeenCalled();
  expect(values.has('workos-test.session')).toBe(false);
  expect(values.has('workos-test.force-login')).toBe(false);
  await client.signIn();
  expect(authorize.mock.calls.at(-1)?.[0].prompt).toBeUndefined();

  await client.clearSession({ reason: 'profile_erased', erased: { profileId: 'profile' } });
  expect(expired).toHaveBeenCalledTimes(1);
  expect(expired).toHaveBeenCalledWith({
    type: 'session-expired',
    reason: 'profile_erased',
    erased: { profileId: 'profile' },
  });
  expect(client.session()).toBeUndefined();
  expect(values.has('workos-test.session')).toBe(false);
  expect(values.get('workos-test.force-login')).toBe('1');
  const reloaded = createWorkOsNativeClient(config, environment);
  fetch.mockResolvedValueOnce(
    new Response(JSON.stringify({ error: 'invalid_grant' }), { status: 400 }),
  );
  await expect(reloaded.signIn()).rejects.toMatchObject({ code: 'token_exchange_failed' });
  expect(authorize.mock.calls.at(-1)?.[0].prompt).toBe('login');
  expect(values.get('workos-test.force-login')).toBe('1');
  await expect(reloaded.signIn()).resolves.toEqual({ status: 'success', subject: 'user_123' });
  expect(authorize.mock.calls.at(-1)?.[0].prompt).toBe('login');
  expect(values.has('workos-test.force-login')).toBe(false);
  await reloaded.signIn();
  expect(authorize.mock.calls.at(-1)?.[0].prompt).toBeUndefined();
});

describe('WorkOS cold-start restore', () => {
  function restoreEnvironment(stored: object, response: () => Promise<Response>) {
    const values = new Map([['restore.session', JSON.stringify(stored)]]);
    const fetch = vi.fn<NativeOidcEnvironment['fetch']>().mockImplementation(response);
    const environment: NativeOidcEnvironment = {
      fetch,
      now: () => 400_000,
      browser: { authorize: vi.fn(), endSession: () => Promise.resolve(true) },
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
    const client = createWorkOsNativeClient(
      {
        issuer: 'https://api.workos.com/',
        clientId: 'client_app',
        redirectUri: 'app://oauth',
        storageKeyPrefix: 'restore',
      },
      environment,
    );
    return { client, fetch, values };
  }
  const expired = {
    subject: 'user_123',
    accessToken: token('user_123', 300),
    refreshToken: 'refresh_old',
    issuedAt: 0,
    expiresAt: 300_000,
  };

  it('refreshes an expired stored session before initialize resolves', async () => {
    const { client, fetch, values } = restoreEnvironment(expired, () =>
      Promise.resolve(
        new Response(
          JSON.stringify({ access_token: token('user_123', 900), refresh_token: 'refresh_new' }),
        ),
      ),
    );
    expect((await client.initialize())?.refreshToken).toBe('refresh_new');
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(JSON.parse(values.get('restore.session') ?? '{}')).toMatchObject({
      refreshToken: 'refresh_new',
    });
  });

  it('keeps an expired session on a network failure and expires it on invalid_grant', async () => {
    const offline = restoreEnvironment(expired, () => Promise.reject(new TypeError('offline')));
    expect((await offline.client.initialize())?.refreshToken).toBe('refresh_old');
    const rejected = restoreEnvironment(expired, () =>
      Promise.resolve(new Response(JSON.stringify({ error: 'invalid_grant' }), { status: 400 })),
    );
    expect(await rejected.client.initialize()).toBeUndefined();
    expect(rejected.values.has('restore.session')).toBe(false);
  });

  it('opens with the expired session after 5 s and publishes the late refresh', async () => {
    vi.useFakeTimers();
    try {
      let answer: (response: Response) => void = () => undefined;
      const { client } = restoreEnvironment(
        expired,
        () =>
          new Promise((resolve) => {
            answer = resolve;
          }),
      );
      const started = vi.fn();
      void client.initialize().then(started);
      await vi.advanceTimersByTimeAsync(5_000);
      expect(started).toHaveBeenCalledWith(expect.objectContaining({ subject: 'user_123' }));
      const changes = vi.fn();
      client.subscribe(changes);
      answer(
        new Response(
          JSON.stringify({ access_token: token('user_123', 900), refresh_token: 'refresh_new' }),
        ),
      );
      await vi.advanceTimersByTimeAsync(0);
      expect(changes).toHaveBeenCalledWith(
        expect.objectContaining({ refreshToken: 'refresh_new' }),
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it('restores a live session without a token request', async () => {
    const { client, fetch } = restoreEnvironment({ ...expired, expiresAt: 900_000 }, () =>
      Promise.reject(new Error('unexpected')),
    );
    expect((await client.initialize())?.subject).toBe('user_123');
    expect(fetch).not.toHaveBeenCalled();
  });
});
