// @vitest-environment jsdom
import { act, cleanup, render } from '@testing-library/react';
import { createElement, useEffect, type ReactNode } from 'react';
import { afterEach, expect, it, vi } from 'vitest';
import { createClerkExpoClient } from './clerk-expo.js';
import type { SecureStoragePort } from './index.js';

const sdk = vi.hoisted(() => ({
  provider: vi.fn<(props: ProviderProps) => void>(),
  loaded: true,
  status: 'ready',
  /** Whether the client of the SDK came from Clerk. */
  answered: true,
  load: vi.fn<() => Promise<void>>(),
  active: true,
  sessionStatus: 'active',
  remaining: [] as unknown[],
  getToken: vi.fn<() => Promise<string | null>>(),
  clearCache: vi.fn<() => void>(),
  signOut: vi.fn<() => Promise<void>>(),
  hosted: vi.fn<() => Promise<{ createdSessionId: string | null }>>(),
}));
const instance = vi.hoisted(() => ({
  get client() {
    return { id: sdk.answered ? 'client_123' : undefined, signedInSessions: sdk.remaining };
  },
  load: () => sdk.load(),
}));
vi.mock('@clerk/expo', () => ({
  getClerkInstance: () => instance,
  ClerkProvider: (props: ProviderProps) => {
    sdk.provider(props);
    return props.children;
  },
  useAuth: () => ({ isLoaded: sdk.loaded }),
  useClerk: () => ({
    status: sdk.status,
    on: (_event: string, listener: (status: string) => void) => {
      listener(sdk.status);
    },
    off: () => undefined,
    get user() {
      return sdk.active ? { id: 'user_123' } : undefined;
    },
    get session() {
      const { getToken, clearCache, sessionStatus } = sdk;
      return sdk.active
        ? { status: sessionStatus, user: { id: 'user_123' }, getToken, clearCache }
        : undefined;
    },
    get client() {
      return { signedInSessions: sdk.remaining };
    },
    /** Drops its own reference before it asks the server, as the SDK does. */
    signOut: () => {
      sdk.active = false;
      return sdk.signOut();
    },
  }),
}));
vi.mock('@clerk/expo/hosted-auth', () => ({
  useHostedAuth: () => ({ startHostedAuth: sdk.hosted }),
}));

interface ProviderProps {
  publishableKey: string;
  tokenCache: {
    getToken(key: string): Promise<string | null>;
    saveToken(key: string, value: string): Promise<void>;
    clearToken(key: string): Promise<void>;
  };
  children: ReactNode;
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  Object.assign(sdk, {
    loaded: true,
    status: 'ready',
    answered: true,
    active: true,
    sessionStatus: 'active',
    remaining: [],
  });
});

it('binds hosted Clerk auth only after loading and delegates the SDK cache to secure storage', async () => {
  const values = new Map<string, string>();
  const storage: SecureStoragePort = {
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
  const { client, Provider } = createClerkExpoClient('pk_test', storage);
  const bind = vi.spyOn(client, 'bind');
  sdk.loaded = false;
  const view = render(createElement(Provider, {}, 'content'));
  expect(view.container.textContent).toBe('content');
  const props = sdk.provider.mock.calls[0]?.[0];
  if (props === undefined) throw new Error('Expected Clerk provider');
  expect(props.publishableKey).toBe('pk_test');
  const cache = props.tokenCache;
  await cache.saveToken('session', 'secret');
  expect(await cache.getToken('session')).toBe('secret');
  await cache.clearToken('session');
  expect(await cache.getToken('session')).toBeNull();
  expect(bind).not.toHaveBeenCalled();
  sdk.loaded = true;
  view.rerender(createElement(Provider, {}, 'content'));
  const port = bind.mock.calls[0]?.[0];
  if (port === undefined) throw new Error('SDK port was not bound');
  expect(port.subject()).toBe('user_123');
  sdk.getToken.mockResolvedValue('access-token');
  expect(await port.getToken(true)).toBe('access-token');
  expect(sdk.getToken).toHaveBeenCalledWith({ skipCache: true });
  sdk.hosted.mockResolvedValue({ createdSessionId: 'session_123' });
  expect(await port.signIn()).toBe(true);
  sdk.hosted.mockResolvedValue({ createdSessionId: null });
  expect(await port.signIn()).toBe(false);
  sdk.signOut.mockResolvedValue();
  await port.signOut();
  expect(sdk.signOut).toHaveBeenCalledTimes(1);
});

it.each([
  ['answers an error', () => sdk.signOut.mockRejectedValueOnce(new Error('503'))],
  ['is unreachable and the SDK hides it', () => sdk.remaining.push('session_123')],
])('keeps the account signed in when Clerk %s', async (_what, fail) => {
  sdk.loaded = true;
  sdk.active = true;
  sdk.remaining = [];
  sdk.signOut.mockResolvedValue();
  const payload = btoa(JSON.stringify({ sub: 'user_123', exp: 4_000_000_000 }));
  sdk.getToken.mockResolvedValue(`header.${payload}.signature`);
  const { client, Provider } = createClerkExpoClient('pk_test', {
    get: () => Promise.resolve(null),
    set: () => Promise.resolve(),
    delete: () => Promise.resolve(),
  });
  render(createElement(Provider, {}, 'content'));
  await client.initialize();
  fail();

  expect(await client.signOut()).toEqual({ providerLogout: 'failed' });
  await client.accessToken({ forceRefresh: true });
  expect(client.session()?.subject).toBe('user_123');

  sdk.remaining = [];
  expect(await client.signOut()).toEqual({ providerLogout: 'completed' });
  expect(await client.accessToken()).toBeUndefined();
  expect(client.session()).toBeUndefined();
});

it('keeps the next account signed in when its sign-out fails after a late answer to the one before', async () => {
  sdk.loaded = true;
  sdk.active = true;
  sdk.remaining = [];
  const payload = btoa(JSON.stringify({ sub: 'user_123', exp: 4_000_000_000 }));
  sdk.getToken.mockResolvedValue(`header.${payload}.signature`);
  const { client, Provider } = createClerkExpoClient('pk_test', {
    get: () => Promise.resolve(null),
    set: () => Promise.resolve(),
    delete: () => Promise.resolve(),
  });
  render(createElement(Provider, {}, 'content'));
  await client.initialize();
  let answerFirst: () => void = () => undefined;
  sdk.signOut.mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        answerFirst = resolve;
      }),
  );
  const first = client.signOut();
  await client.clearSession();
  sdk.hosted.mockImplementationOnce(() => {
    sdk.active = true;
    return Promise.resolve({ createdSessionId: 'session_456' });
  });
  await client.signIn();
  let refuseSecond: (cause: Error) => void = () => undefined;
  sdk.signOut.mockImplementationOnce(
    () =>
      new Promise((_resolve, reject) => {
        refuseSecond = reject;
      }),
  );
  const second = client.signOut();
  await Promise.resolve();
  answerFirst();
  await first;
  refuseSecond(new Error('503'));

  await expect(second).resolves.toEqual({ providerLogout: 'failed' });
  await client.accessToken({ forceRefresh: true });
  expect(client.session()?.subject).toBe('user_123');
});

function lockedStorage(): SecureStoragePort {
  return {
    get: () => Promise.resolve(null),
    set: () => Promise.resolve(),
    delete: () => Promise.resolve(),
  };
}

it('does not take the empty objects of a loaded SDK for a signed-out person', () => {
  sdk.answered = false;
  sdk.active = false;
  const { client, Provider } = createClerkExpoClient('pk_test', lockedStorage());
  const bind = vi.spyOn(client, 'bind');
  render(createElement(Provider, {}, 'content'));
  expect(bind).not.toHaveBeenCalled();
});

it('loads the SDK again after a failure and mounts only the SDK anew', async () => {
  vi.useFakeTimers();
  Object.assign(sdk, { loaded: false, status: 'error', answered: false });
  sdk.load.mockReset().mockRejectedValueOnce(new Error('offline')).mockResolvedValue();
  const { client, Provider } = createClerkExpoClient('pk_test', lockedStorage());
  const bind = vi.spyOn(client, 'bind');
  const mounted = vi.fn();
  function App() {
    useEffect(mounted, []);
    return 'content';
  }
  const view = render(createElement(Provider, {}, createElement(App)));
  await act(() => vi.advanceTimersByTimeAsync(0));
  expect(sdk.load).toHaveBeenCalledTimes(1);
  Object.assign(sdk, { loaded: true, status: 'ready', answered: true });
  await act(() => vi.advanceTimersByTimeAsync(2_100));
  expect(sdk.load).toHaveBeenCalledTimes(2);
  await act(() => vi.advanceTimersByTimeAsync(50));
  expect(bind).toHaveBeenCalled();
  expect(view.container.textContent).toBe('content');
  expect(mounted).toHaveBeenCalledTimes(1);
  view.unmount();
  await vi.advanceTimersByTimeAsync(60_000);
  expect(sdk.load).toHaveBeenCalledTimes(2);
});

it.each([
  ['its load', false],
  ['a render after its load', true],
])(
  'tells once that the client of the SDK has a wrong shape and goes on after %s',
  async (_when, rendersLoaded) => {
    vi.useFakeTimers();
    Object.assign(sdk, { loaded: false, status: 'error', answered: true, remaining: undefined });
    sdk.load.mockReset().mockImplementation(() => {
      sdk.loaded = rendersLoaded;
      return Promise.resolve();
    });
    const { client, Provider } = createClerkExpoClient('pk_test', lockedStorage());
    const bind = vi.spyOn(client, 'bind');
    const failure = vi.fn<(cause: Error) => void>();
    client.subscribeFailure(failure);
    const view = render(createElement(Provider, {}, 'content'));
    await act(() => vi.advanceTimersByTimeAsync(0));
    view.rerender(createElement(Provider, {}, 'content'));
    expect(view.container.textContent).toBe('content');
    await act(() => vi.advanceTimersByTimeAsync(20_000));
    expect(sdk.load.mock.calls.length).toBeGreaterThan(2);
    expect(failure).toHaveBeenCalledTimes(1);
    expect(failure.mock.calls[0]?.[0].name).toBe('TypeError');
    expect(bind).not.toHaveBeenCalled();

    sdk.load.mockResolvedValue();
    Object.assign(sdk, { loaded: true, status: 'ready', remaining: [] });
    await act(() => vi.advanceTimersByTimeAsync(60_000));
    await act(() => vi.advanceTimersByTimeAsync(50));
    expect(bind).toHaveBeenCalled();
  },
);

it('tells nothing about loads without network', async () => {
  vi.useFakeTimers();
  Object.assign(sdk, { loaded: false, status: 'error', answered: false });
  sdk.load
    .mockReset()
    .mockRejectedValueOnce(new TypeError('Network request failed'))
    .mockRejectedValueOnce(new Error('ClerkJS: Network error at "https://clerk.example.test"'))
    .mockReturnValue(new Promise<never>(() => undefined));
  const { client, Provider } = createClerkExpoClient('pk_test', lockedStorage());
  const failure = vi.fn();
  client.subscribeFailure(failure);
  render(createElement(Provider, {}, 'content'));
  await act(() => vi.advanceTimersByTimeAsync(60_000));
  expect(sdk.load.mock.calls.length).toBeGreaterThan(2);
  expect(failure).not.toHaveBeenCalled();
});

it('loads the SDK again when a load never ends', async () => {
  vi.useFakeTimers();
  Object.assign(sdk, { loaded: false, status: 'error', answered: false });
  sdk.load
    .mockReset()
    .mockReturnValueOnce(new Promise<never>(() => undefined))
    .mockResolvedValue();
  const { client, Provider } = createClerkExpoClient('pk_test', lockedStorage());
  const bind = vi.spyOn(client, 'bind');
  render(createElement(Provider, {}, 'content'));
  await act(() => vi.advanceTimersByTimeAsync(44_000));
  expect(sdk.load).toHaveBeenCalledTimes(1);

  Object.assign(sdk, { loaded: true, status: 'ready', answered: true });
  await act(() => vi.advanceTimersByTimeAsync(3_100));
  expect(sdk.load).toHaveBeenCalledTimes(2);
  await act(() => vi.advanceTimersByTimeAsync(50));
  expect(bind).toHaveBeenCalled();
});

it('drops a token request of the SDK only when it gets no answer at all', async () => {
  vi.useFakeTimers();
  sdk.clearCache.mockReset();
  const { client, Provider } = createClerkExpoClient('pk_test', lockedStorage());
  const bind = vi.spyOn(client, 'bind');
  render(createElement(Provider, {}, 'content'));
  const port = bind.mock.calls[0]?.[0];
  if (port === undefined) throw new Error('SDK port was not bound');

  sdk.getToken.mockReturnValue(
    new Promise((resolve) => {
      setTimeout(() => {
        resolve('late-token');
      }, 40_000);
    }),
  );
  const slow = port.getToken(false);
  await vi.advanceTimersByTimeAsync(40_000);
  await expect(slow).resolves.toBe('late-token');
  await vi.advanceTimersByTimeAsync(40_000);
  expect(sdk.clearCache).not.toHaveBeenCalled();

  sdk.getToken.mockReturnValue(new Promise<never>(() => undefined));
  void port.getToken(false);
  await vi.advanceTimersByTimeAsync(44_000);
  void port.getToken(false);
  expect(sdk.clearCache).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(1_000);
  expect(sdk.clearCache).toHaveBeenCalledOnce();
});

it('does not treat a pending session as signed in and binds once it is active', async () => {
  vi.useFakeTimers();
  sdk.sessionStatus = 'pending';
  const payload = btoa(JSON.stringify({ sub: 'user_123', exp: 4_000_000_000 }));
  sdk.getToken.mockResolvedValue(`header.${payload}.signature`);
  const { client, Provider } = createClerkExpoClient('pk_test', lockedStorage());
  const bind = vi.spyOn(client, 'bind');
  const changes = vi.fn();
  client.subscribe(changes);

  const view = render(createElement(Provider, {}, 'content'));
  const init = client.initialize();
  await vi.advanceTimersByTimeAsync(5_000);
  expect(await init).toBeUndefined();
  expect(bind).not.toHaveBeenCalled();
  expect(changes).not.toHaveBeenCalled();

  sdk.sessionStatus = 'active';
  view.rerender(createElement(Provider, {}, 'content'));
  await vi.advanceTimersByTimeAsync(0);
  expect(bind).toHaveBeenCalledTimes(1);
  expect(client.session()?.subject).toBe('user_123');
  expect(changes).toHaveBeenCalledWith(expect.objectContaining({ subject: 'user_123' }));
});

it('keeps a stored person signed in while the session is pending and recovers when active', async () => {
  vi.useFakeTimers();
  const values = new Map<string, string>();
  const storage: SecureStoragePort = {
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
  const payload = btoa(
    JSON.stringify({
      iss: 'https://clerk.example.test',
      sub: 'user_123',
      sid: 'sess_abcdefghijklmnop',
      iat: 100,
      exp: 4_000_000_000,
    }),
  ).replace(/=+$/u, '');
  const freshToken = `header.${payload}.abcdefghijklmnopqrstuvwxyz`;
  sdk.getToken.mockResolvedValue(freshToken);
  const first = createClerkExpoClient('pk_test', storage);
  const firstView = render(createElement(first.Provider, {}, 'content'));
  await first.client.initialize();
  await vi.advanceTimersByTimeAsync(0);
  expect(values.size).toBe(1);
  firstView.unmount();

  sdk.sessionStatus = 'pending';
  const second = createClerkExpoClient('pk_test', storage);
  const expired = vi.fn();
  second.client.subscribeSessionExpired(expired);
  const secondView = render(createElement(second.Provider, {}, 'content'));
  const init = second.client.initialize();
  await vi.advanceTimersByTimeAsync(5_000);
  expect(await init).toMatchObject({ subject: 'user_123' });
  expect(second.client.session()?.accessToken).not.toBe(freshToken);
  expect(expired).not.toHaveBeenCalled();
  expect(values.size).toBe(1);

  sdk.sessionStatus = 'active';
  secondView.rerender(createElement(second.Provider, {}, 'content'));
  await vi.advanceTimersByTimeAsync(0);
  expect(second.client.session()?.accessToken).toBe(freshToken);
  expect(expired).not.toHaveBeenCalled();
});

it('keeps a bound session when it turns pending and recovers once it is active again', async () => {
  const values = new Map<string, string>();
  const storage: SecureStoragePort = {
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
  const makeToken = (iat: number) => {
    const payload = btoa(
      JSON.stringify({
        iss: 'https://clerk.example.test',
        sub: 'user_123',
        sid: 'sess_abcdefghijklmnop',
        iat,
        exp: 4_000_000_000,
      }),
    ).replace(/=+$/u, '');
    return `header.${payload}.abcdefghijklmnopqrstuvwxyz`;
  };
  const initialToken = makeToken(100);
  const freshToken = makeToken(200);
  sdk.getToken.mockResolvedValue(initialToken);
  const { client, Provider } = createClerkExpoClient('pk_test', storage);
  const expired = vi.fn();
  client.subscribeSessionExpired(expired);
  render(createElement(Provider, {}, 'content'));
  await client.initialize();
  expect(client.session()?.accessToken).toBe(initialToken);
  expect(values.size).toBe(1);

  sdk.sessionStatus = 'pending';
  await expect(client.accessToken({ forceRefresh: true })).rejects.toMatchObject({
    code: 'refresh_failed',
    retryable: true,
  });
  expect(client.session()?.accessToken).toBe(initialToken);
  expect(values.size).toBe(1);
  expect(expired).not.toHaveBeenCalled();

  sdk.sessionStatus = 'active';
  sdk.getToken.mockResolvedValue(freshToken);
  expect(await client.accessToken({ forceRefresh: true })).toBe(freshToken);
  expect(client.session()?.accessToken).toBe(freshToken);
  expect(expired).not.toHaveBeenCalled();
});
