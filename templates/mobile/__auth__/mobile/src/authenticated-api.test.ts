import { describe, expect, it, jest } from '@jest/globals';
import { MockFetch } from '@baukit/api-runtime';

import { type AuthTokenClient, createAuthenticatedApiRuntime } from './authenticated-api';

const unauthorized = {
  error: {
    code: 'unauthenticated',
    message: 'Authentication required',
    requestId: 'request-1',
    details: {},
  },
};

function tokenClient(...tokens: (string | undefined)[]) {
  const accessToken = jest.fn<AuthTokenClient['accessToken']>();
  for (const token of tokens) {
    accessToken.mockResolvedValueOnce(token);
  }
  return accessToken;
}

function runtimeFor(accessToken: AuthTokenClient['accessToken'], fetch?: MockFetch) {
  return createAuthenticatedApiRuntime({
    auth: { accessToken, clearSession: () => undefined },
    sessionSubject: () => 'profile-a',
    baseUrl: 'https://api.example.test',
    environment: 'test',
    ...(fetch === undefined ? {} : { fetch: fetch.fetch }),
  });
}

/** Hands out an expired token until the caller asks for a refresh. */
function expiredSession() {
  let token = 'expired-token';
  return jest.fn<AuthTokenClient['accessToken']>((options) => {
    if (options?.forceRefresh === true) token = 'fresh-token';
    return Promise.resolve(token);
  });
}

function refreshesOf(accessToken: ReturnType<typeof expiredSession>): number {
  return accessToken.mock.calls.filter(([options]) => options?.forceRefresh === true).length;
}

describe('authenticated API runtime', () => {
  it('refreshes credentials and replays a 401 once', async () => {
    const fetch = new MockFetch()
      .enqueueJson(unauthorized, { status: 401 })
      .enqueueJson({ id: 'user-1', subject: 'subject-1' });
    const accessToken = expiredSession();

    await expect(runtimeFor(accessToken, fetch).fetch('/me')).resolves.toHaveProperty(
      'status',
      200,
    );

    expect(fetch.requests).toHaveLength(2);
    expect(fetch.request(0).headers.get('authorization')).toBe('Bearer expired-token');
    expect(fetch.request(1).headers.get('authorization')).toBe('Bearer fresh-token');
    expect(refreshesOf(accessToken)).toBe(1);
  });

  it('passes the traceparent provider through to every request', async () => {
    const fetch = new MockFetch().enqueueJson({ id: 'user-1', subject: 'subject-1' });
    const traceparent = '00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01';
    const runtime = createAuthenticatedApiRuntime({
      auth: { accessToken: () => Promise.resolve(undefined), clearSession: () => undefined },
      sessionSubject: () => 'profile-a',
      baseUrl: 'https://api.example.test',
      environment: 'test',
      fetch: fetch.fetch,
      traceparentProvider: () => traceparent,
    });

    await runtime.fetch('/me');

    expect(fetch.request(0).headers.get('traceparent')).toBe(traceparent);
  });

  it('stops after one replay when the refreshed request is also unauthorized', async () => {
    const fetch = new MockFetch()
      .enqueueJson(unauthorized, { status: 401 })
      .enqueueJson(unauthorized, { status: 401 });
    const accessToken = expiredSession();

    await expect(runtimeFor(accessToken, fetch).fetch('/me')).rejects.toMatchObject({
      status: 401,
    });

    expect(fetch.requests).toHaveLength(2);
    expect(refreshesOf(accessToken)).toBe(1);
  });

  it('sends no bearer token and skips the replay without a session', async () => {
    const fetch = new MockFetch().enqueueJson(unauthorized, { status: 401 });
    const accessToken = tokenClient(undefined, undefined);

    await expect(runtimeFor(accessToken, fetch).fetch('/me')).rejects.toMatchObject({
      status: 401,
    });

    expect(fetch.requests).toHaveLength(1);
    expect(fetch.request(0).headers.get('authorization')).toBeNull();
    expect(accessToken).toHaveBeenLastCalledWith({ forceRefresh: true });
  });

  it('falls back to the global fetch', async () => {
    const fetch = new MockFetch().enqueueJson({ id: 'user-1', subject: 'subject-1' });
    const globalFetch = jest.spyOn(globalThis, 'fetch').mockImplementation(fetch.fetch);

    await expect(runtimeFor(tokenClient('token')).fetch('/me')).resolves.toHaveProperty(
      'status',
      200,
    );

    expect(globalFetch).toHaveBeenCalledTimes(1);
    globalFetch.mockRestore();
  });
});

it('says that a renewal failed instead of handing the 401 to the caller', async () => {
  const fetch = new MockFetch().enqueueJson(unauthorized, { status: 401 });
  const cause = new Error('the sign-in service answered 503');
  const clearSession = jest.fn<() => void>();
  const onProfileErased = jest.fn<() => void>();
  const runtime = createAuthenticatedApiRuntime({
    auth: {
      accessToken: (options) =>
        options?.forceRefresh === true ? Promise.reject(cause) : Promise.resolve('valid-token'),
      clearSession,
    },
    onProfileErased,
    sessionSubject: () => 'profile-a',
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: fetch.fetch,
  });

  await expect(runtime.fetch('/items', { method: 'POST', body: '{}' })).rejects.toMatchObject({
    name: 'NetworkError',
    cause,
  });
  expect(fetch.requests).toHaveLength(1);
  expect(clearSession).not.toHaveBeenCalled();
  expect(onProfileErased).not.toHaveBeenCalled();
});

it('never repeats a write with the token of the account that signed in meanwhile', async () => {
  const fetch = new MockFetch().enqueueJson(unauthorized, { status: 401 }).enqueueJson({});
  let account = 'account-a';
  const runtime = createAuthenticatedApiRuntime({
    auth: {
      accessToken: (options) => {
        if (options?.forceRefresh === true) account = 'account-b';
        return Promise.resolve(`token of ${account}`);
      },
      clearSession: () => undefined,
    },
    sessionSubject: () => account,
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: fetch.fetch,
  });

  await expect(runtime.fetch('/items', { method: 'POST', body: '{}' })).rejects.toMatchObject({
    code: 'account_changed',
  });
  expect(fetch.requests.map((request) => request.headers.get('authorization'))).toEqual([
    'Bearer token of account-a',
  ]);
});

it('clears an erased profile session and uses the signed-out route without refresh', async () => {
  const fetch = new MockFetch().enqueueJson(
    {
      error: { ...unauthorized.error, code: 'profile_erased' },
    },
    { status: 401 },
  );
  const order: string[] = [];
  const clearSession = jest.fn(() => {
    order.push('clear');
  });
  const onProfileErased = jest.fn(() => {
    order.push('signed-out');
  });
  const accessToken = jest.fn<AuthTokenClient['accessToken']>().mockResolvedValue('old-token');
  const runtime = createAuthenticatedApiRuntime({
    auth: { accessToken, clearSession },
    onProfileErased,
    sessionSubject: () => 'profile-a',
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: fetch.fetch,
  });
  await expect(runtime.fetch('/me')).rejects.toMatchObject({ code: 'profile_erased' });
  expect(clearSession).toHaveBeenCalledTimes(1);
  expect(clearSession).toHaveBeenCalledWith({
    reason: 'profile_erased',
    erased: { profileId: 'profile-a', account: undefined },
  });
  expect(onProfileErased).toHaveBeenCalledTimes(1);
  expect(order).toEqual(['clear', 'signed-out']);
  expect(accessToken).not.toHaveBeenCalledWith({ forceRefresh: true });
  expect(fetch.requests).toHaveLength(1);
});

it('reports a profile that was erased after its account left, and keeps the session', async () => {
  let profileId = 'profile-a';
  const fetch = new MockFetch().enqueue(() => {
    profileId = 'profile-b';
    const error = { ...unauthorized.error, code: 'profile_erased' };
    return Response.json({ error }, { status: 401 });
  });
  const clearSession = jest.fn<(event: unknown) => void>();
  const onOtherProfileErased = jest.fn<(event: unknown) => void>();
  const runtime = createAuthenticatedApiRuntime({
    auth: { accessToken: () => Promise.resolve('token'), clearSession },
    onOtherProfileErased,
    sessionSubject: () => profileId,
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: fetch.fetch,
  });

  await expect(runtime.fetch('/me')).rejects.toMatchObject({ code: 'profile_erased' });

  expect(onOtherProfileErased).toHaveBeenCalledWith({ profileId: 'profile-a', account: undefined });
  expect(clearSession).not.toHaveBeenCalled();
});
