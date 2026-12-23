import { {% if not context.auth_clerk %}afterEach, beforeEach, {% endif %}describe, expect, it } from '@jest/globals';
{% if context.auth_clerk %}import { render, screen, waitFor } from '@testing-library/react-native';
import type { PropsWithChildren } from 'react';
import { Text } from 'react-native';
{% endif %}
{% if context.auth_clerk %}import {
  MockFetch,
  unverifiedSignInSessionFromJwt,
  withoutTokenCredential,
} from '@baukit/api-runtime';{% else %}import { unverifiedSignInSessionFromJwt } from '@baukit/api-runtime';{% endif %}

jest.mock('expo-constants', () => ({
  __esModule: true,
  default: {
    expoConfig: {
      extra: {% if context.auth_clerk %}{ clerkPublishableKey: 'pk_test_placeholder' }{% else %}{ workosApiHostname: 'auth.example.invalid', workosClientId: 'client_placeholder' }{% endif %},
    },
  },
}));
{% if context.auth_clerk %}const mockStorage = new Map<string, string>();
jest.mock('../auth-storage', () => ({
  authStorage: {
    get: (key: string) => Promise.resolve(mockStorage.get(key) ?? null),
    set: (key: string, value: string) => Promise.resolve(void mockStorage.set(key, value)),
    delete: (key: string) => Promise.resolve(void mockStorage.delete(key)),
  },
}));{% else %}const mockSecureStore = new Map<string, string>();
jest.mock('expo-secure-store', () => ({
  getItemAsync: (key: string) => Promise.resolve(mockSecureStore.get(key) ?? null),
  setItemAsync: (key: string, value: string) => {
    mockSecureStore.set(key, value);
    return Promise.resolve();
  },
  deleteItemAsync: (key: string) => {
    mockSecureStore.delete(key);
    return Promise.resolve();
  },
}));{% endif %}

function unsignedJwt(payload: unknown): string {
  const encoded = btoa(JSON.stringify(payload)).replaceAll('+', '-').replaceAll('/', '_');
  return `header.${encoded.replace(/=+$/u, '')}.signature-of-the-token`;
}

{% if context.auth_clerk %}const mockSdk = {
  loaded: true,
  load: jest.fn<Promise<void>, []>(() => Promise.resolve()),
  getToken: jest.fn<Promise<string | null>, [unknown]>(),
  startHostedAuth: jest.fn<Promise<{ createdSessionId: string | null }>, []>(),
  signOut: jest.fn<Promise<void>, []>(() => Promise.resolve()),
  providerProps: [] as unknown[],
};

jest.mock('@clerk/expo', () => ({
  ClerkProvider: (props: PropsWithChildren<Record<string, unknown>>) => {
    mockSdk.providerProps.push(props);
    return props.children;
  },
  getClerkInstance: () => ({
    client: { id: mockSdk.loaded ? 'client_clerk' : undefined },
    load: () => mockSdk.load(),
  }),
  useAuth: () => ({ isLoaded: mockSdk.loaded }),
  useClerk: () => ({
    status: mockSdk.loaded ? 'ready' : 'error',
    on: () => undefined,
    off: () => undefined,
    user: { id: 'user_clerk' },
    session: { getToken: (options: unknown) => mockSdk.getToken(options) },
    client: { signedInSessions: [] },
    signOut: () => mockSdk.signOut(),
  }),
}));
jest.mock('@clerk/expo/hosted-auth', () => ({
  useHostedAuth: () => ({ startHostedAuth: () => mockSdk.startHostedAuth() }),
}));

import { createAccountSession } from '@baukit/auth-native/account';
import { createAuthenticatedApiRuntime } from '../authenticated-api';
import { signInAdapter } from './production';

const clerkToken = unsignedJwt({
  iss: 'https://clerk.example.test',
  iat: Math.floor(Date.now() / 1000),
  sub: 'user_clerk',
  sid: 'sess_clerk',
  v: 2,
  o: { id: 'org_clerk', rol: 'admin', slg: 'acme', per: 'items:read,items:write' },
  exp: Math.floor(Date.now() / 1000) + 300,
});

async function mountProvider(): Promise<void> {
  const Provider = signInAdapter.Provider;
  if (Provider === undefined) throw new Error('Clerk adapter must provide its SDK provider.');
  await render(
    <Provider>
      <Text>app</Text>
    </Provider>,
  );
  await waitFor(() => {
    expect(screen.getByText('app')).toBeTruthy();
  });
}

describe('Clerk production sign-in adapter', () => {
  it('starts signed in without network and sends no request until Clerk issued a new token', async () => {
    const saved = withoutTokenCredential(clerkToken);
    if (saved === undefined) throw new Error('Expected the claims of the token.');
    mockStorage.set('clerk.pk_test_placeholder.session', saved);
    mockSdk.loaded = false;
    mockSdk.load.mockRejectedValue(new TypeError('Network request failed'));
    await mountProvider();
    const { client } = signInAdapter;

    await expect(client.initialize()).resolves.toMatchObject({ subject: 'user_clerk' });
    const api = new MockFetch().enqueueJson({ id: 'profile' });
    const runtime = createAuthenticatedApiRuntime({
      auth: client,
      baseUrl: 'https://api.example.test',
      environment: 'test',
      fetch: api.fetch,
      sessionSubject: () => undefined,
    });
    for (const path of ['/me', '/items', '/me/push-devices']) {
      await expect(runtime.fetch(path)).rejects.toThrow('API credentials could not be renewed');
    }
    await expect(createAccountSession(client, 'user_clerk').accessToken()).rejects.toMatchObject({
      code: 'refresh_failed',
    });
    expect(api.requests).toHaveLength(0);

    mockSdk.loaded = true;
    mockSdk.load.mockResolvedValue(undefined);
    mockSdk.getToken.mockResolvedValue(clerkToken);
    await waitFor(
      () => {
        expect(client.session()?.accessToken).toBe(clerkToken);
      },
      { timeout: 4_000 },
    );
    await expect(runtime.fetch('/me')).resolves.toHaveProperty('ok', true);
    expect(api.request(0).headers.get('authorization')).toBe(`Bearer ${clerkToken}`);
  });

  it('hands the publishable key to the Clerk SDK and maps its session token', async () => {
    mockSdk.getToken.mockResolvedValue(clerkToken);
    mockSdk.startHostedAuth.mockResolvedValue({ createdSessionId: 'sess_clerk' });
    await mountProvider();

    expect(signInAdapter.providerLabel).toBe('Clerk');
    expect(mockSdk.providerProps[0]).toMatchObject({ publishableKey: 'pk_test_placeholder' });
    await expect(signInAdapter.client.signIn()).resolves.toMatchObject({ status: 'success' });
    const token = await signInAdapter.client.accessToken();
    expect(unverifiedSignInSessionFromJwt(token ?? '')).toEqual({
      sessionId: 'sess_clerk',
      user: { id: 'user_clerk' },
      organization: {
        id: 'org_clerk',
        role: 'admin',
        slug: 'acme',
        permissions: ['items:read', 'items:write'],
      },
    });

    await signInAdapter.client.signOut();
    expect(mockSdk.signOut).toHaveBeenCalledTimes(1);
  });

  it('reports a cancelled hosted sign-in', async () => {
    mockSdk.startHostedAuth.mockResolvedValue({ createdSessionId: null });
    await mountProvider();

    await expect(signInAdapter.client.signIn()).resolves.toMatchObject({ status: 'cancelled' });
  });
});
{% else %}import { MockFetch } from '@baukit/api-runtime';
import { isRecord, parseJson } from '@baukit/type-guards';
import * as WebBrowser from 'expo-web-browser';

import { createAuthenticatedApiRuntime } from '../authenticated-api';
import { PRODUCT_NAME } from '../product';
import type { SignInAdapter } from './port';

const mockOpenAuthSession = jest.fn<Promise<WebBrowser.WebBrowserAuthSessionResult>, unknown[]>(
  () => Promise.resolve({ type: 'success' as const, url: '' }),
);
const mockBrowser = {
  prompt: jest.fn<Promise<unknown>, []>(),
  requests: [] as unknown[],
};

jest.mock('expo-crypto', () => ({
  getRandomBytesAsync: (size: number) => Promise.resolve(new Uint8Array(size)),
}));
jest.mock('expo-web-browser', () => ({
  maybeCompleteAuthSession: jest.fn(),
  openAuthSessionAsync: (...args: unknown[]) => mockOpenAuthSession(...args),
  WebBrowserResultType: { DISMISS: 'dismiss' },
}));
jest.mock('expo-auth-session', () => ({
  makeRedirectUri: ({ scheme, path }: { scheme: string; path: string }) => `${scheme}://${path}`,
  ResponseType: { Code: 'code' },
  Prompt: { Login: 'login' },
  AuthRequest: class {
    public readonly state = 'expected-state';
    public readonly codeVerifier = 'verifier-from-auth-session';
    public constructor(request: unknown) {
      mockBrowser.requests.push(request);
    }
    public promptAsync(): Promise<unknown> {
      return mockBrowser.prompt();
    }
  },
}));

const mockFetch = jest.fn<Promise<Response>, [string, RequestInit | undefined]>();

jest.mock('@baukit/auth-native/expo', () => {
  const actual = jest.requireActual<typeof import('@baukit/auth-native/expo')>(
    '@baukit/auth-native/expo',
  );
  return {
    ...actual,
    createExpoOidcEnvironment: (
      ...[options]: Parameters<typeof actual.createExpoOidcEnvironment>
    ) =>
      actual.createExpoOidcEnvironment({ ...options, fetch: (url, init) => mockFetch(url, init) }),
  };
});

import { signInAdapter } from './production';

const workosToken = unsignedJwt({
  sub: 'user_workos',
  sid: 'session_workos',
  org_id: 'org_workos',
  role: 'member',
  permissions: ['items:read'],
  exp: Math.floor(Date.now() / 1000) + 300,
});

describe('WorkOS production sign-in adapter', () => {
  it('runs AuthKit PKCE against the configured issuer and maps its access token', async () => {
    const calls: { url: string; body?: string }[] = [];
    mockFetch.mockImplementation((url, init) => {
      calls.push({ url, ...(typeof init?.body === 'string' ? { body: init.body } : {}) });
      return Promise.resolve(
        new Response(JSON.stringify({ access_token: workosToken, refresh_token: 'refresh' }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        }),
      );
    });
    mockBrowser.prompt.mockResolvedValue({
      type: 'success',
      params: { code: 'workos-code', state: 'expected-state' },
    });

    expect(signInAdapter.providerLabel).toBe('WorkOS');
    await expect(signInAdapter.client.signIn()).resolves.toEqual({
      status: 'success',
      subject: 'user_workos',
    });

    expect(mockBrowser.requests[0]).toMatchObject({
      clientId: 'client_placeholder',
      usePKCE: true,
    });
    expect(calls).toHaveLength(1);
    expect(calls[0]?.url).toBe('https://auth.example.invalid/user_management/authenticate');
    expect(JSON.parse(calls[0]?.body ?? '{}')).toMatchObject({
      grant_type: 'authorization_code',
      code: 'workos-code',
      code_verifier: 'verifier-from-auth-session',
    });
    const token = await signInAdapter.client.accessToken();
    expect(unverifiedSignInSessionFromJwt(token ?? '')).toEqual({
      sessionId: 'session_workos',
      user: { id: 'user_workos' },
      organization: { id: 'org_workos', role: 'member', permissions: ['items:read'] },
    });
  });

  it('reports a dismissed browser sign-in', async () => {
    mockBrowser.prompt.mockResolvedValue({ type: 'dismiss' });

    await expect(signInAdapter.client.signIn()).resolves.toEqual({
      status: 'cancelled',
      reason: 'dismiss',
    });
  });
});

const SESSION_KEY = `${PRODUCT_NAME}.oidc.session`;
const TOKEN_ENDPOINT = 'https://auth.example.invalid/user_management/authenticate';
const LIFETIME_SECONDS = 300;
let issued = 0;

function accessTokenAt(nowMs: number): string {
  issued += 1;
  return unsignedJwt({
    sub: 'user_workos',
    sid: 'session_workos',
    jti: `token_${String(issued)}`,
    exp: Math.floor(nowMs / 1000) + LIFETIME_SECONDS,
  });
}

function tokenResponse(refreshToken: string): Promise<Response> {
  return Promise.resolve(
    new Response(
      JSON.stringify({ access_token: accessTokenAt(Date.now()), refresh_token: refreshToken }),
      {
        status: 200,
        headers: { 'content-type': 'application/json' },
      },
    ),
  );
}

function refreshBodies(): Record<string, unknown>[] {
  return mockFetch.mock.calls
    .map(([, init]) => parseJson(typeof init?.body === 'string' ? init.body : null, isRecord))
    .filter((body) => body !== undefined)
    .filter((body) => body['grant_type'] === 'refresh_token');
}

function storedSession(): Record<string, unknown> | undefined {
  return parseJson(mockSecureStore.get(SESSION_KEY) ?? null, isRecord);
}

function freshAdapter(): SignInAdapter {
  let adapter: SignInAdapter | undefined;
  jest.isolateModules(() => {
    adapter = jest.requireActual<typeof import('./production')>('./production').signInAdapter;
  });
  if (adapter === undefined) throw new Error('production adapter did not load');
  return adapter;
}

async function signedInAdapter(): Promise<SignInAdapter> {
  mockFetch.mockImplementationOnce(() => tokenResponse('refresh_1'));
  mockBrowser.prompt.mockResolvedValue({
    type: 'success',
    params: { code: 'workos-code', state: 'expected-state' },
  });
  const adapter = freshAdapter();
  await expect(adapter.client.signIn()).resolves.toEqual({
    status: 'success',
    subject: 'user_workos',
  });
  return adapter;
}

function advance(milliseconds: number): void {
  const now = Date.now() + milliseconds;
  jest.spyOn(Date, 'now').mockReturnValue(now);
}

describe('WorkOS production session', () => {
  beforeEach(() => {
    mockSecureStore.clear();
    mockFetch.mockReset();
    mockOpenAuthSession.mockClear();
  });
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it('keeps the session in SecureStore and refreshes before the access token expires', async () => {
    const adapter = await signedInAdapter();
    expect(storedSession()).toMatchObject({ refreshToken: 'refresh_1' });
    const first = await adapter.client.accessToken();
    expect(refreshBodies()).toHaveLength(0);

    advance((LIFETIME_SECONDS - 10) * 1000);
    mockFetch.mockImplementationOnce(() => tokenResponse('refresh_2'));
    const second = await adapter.client.accessToken();

    expect(second).not.toBe(first);
    expect(refreshBodies()).toEqual([
      { grant_type: 'refresh_token', client_id: 'client_placeholder', refresh_token: 'refresh_1' },
    ]);
    expect(mockFetch.mock.calls.at(-1)?.[0]).toBe(TOKEN_ENDPOINT);
  });

  it('stores the rotated refresh token and drops the old one', async () => {
    const adapter = await signedInAdapter();
    mockFetch.mockImplementationOnce(() => tokenResponse('refresh_2'));
    await adapter.client.accessToken({ forceRefresh: true });
    mockFetch.mockImplementationOnce(() => tokenResponse('refresh_3'));
    await adapter.client.accessToken({ forceRefresh: true });

    expect(refreshBodies().map((body) => body['refresh_token'])).toEqual([
      'refresh_1',
      'refresh_2',
    ]);
    expect(storedSession()).toMatchObject({ refreshToken: 'refresh_3' });
    expect([...mockSecureStore.values()].join()).not.toContain('refresh_2');
  });

  it('refreshes once on a 401 from the product API and replays with the new token', async () => {
    const adapter = await signedInAdapter();
    const stale = await adapter.client.accessToken();
    const api = new MockFetch()
      .enqueueJson(
        {
          error: {
            code: 'unauthenticated',
            message: 'Authentication required',
            requestId: 'r',
            details: {},
          },
        },
        { status: 401 },
      )
      .enqueueJson({ id: 'user-1' });
    mockFetch.mockImplementationOnce(() => tokenResponse('refresh_2'));
    const runtime = createAuthenticatedApiRuntime({
      auth: adapter.client,
      baseUrl: 'https://api.example.test',
      environment: 'test',
      fetch: api.fetch,
      sessionSubject: () => undefined,
    });

    await expect(runtime.fetch('/me')).resolves.toHaveProperty('status', 200);

    expect(refreshBodies()).toHaveLength(1);
    expect(api.request(0).headers.get('authorization')).toBe(`Bearer ${stale ?? ''}`);
    expect(api.request(1).headers.get('authorization')).toBe(
      `Bearer ${(await adapter.client.accessToken()) ?? ''}`,
    );
    expect(api.request(1).headers.get('authorization')).not.toBe(`Bearer ${stale ?? ''}`);
  });

  it('runs one refresh while concurrent requests wait for it', async () => {
    const adapter = await signedInAdapter();
    let release: (() => void) | undefined;
    mockFetch.mockImplementationOnce(
      () =>
        new Promise<Response>((resolve) => {
          release = () => {
            void tokenResponse('refresh_2').then(resolve);
          };
        }),
    );
    advance((LIFETIME_SECONDS - 10) * 1000);
    const pending = [
      adapter.client.accessToken(),
      adapter.client.accessToken({ forceRefresh: true }),
      adapter.client.accessToken(),
    ];
    await Promise.resolve();
    await Promise.resolve();
    expect(release).toBeDefined();
    release?.();
    const tokens = await Promise.all(pending);

    expect(refreshBodies()).toHaveLength(1);
    expect(new Set(tokens).size).toBe(1);
    expect(storedSession()).toMatchObject({ refreshToken: 'refresh_2' });
  });

  it('expires the session when WorkOS rejects the refresh token with invalid_grant', async () => {
    const adapter = await signedInAdapter();
    const expired = jest.fn();
    adapter.client.subscribeSessionExpired(expired);
    mockFetch.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          error: 'invalid_grant',
          error_description: 'Refresh token already exchanged.',
        }),
        {
          status: 400,
          headers: { 'content-type': 'application/json' },
        },
      ),
    );

    await expect(adapter.client.accessToken({ forceRefresh: true })).resolves.toBeUndefined();

    expect(expired).toHaveBeenCalledWith({ type: 'session-expired', reason: 'refresh_rejected' });
    expect(mockSecureStore.has(SESSION_KEY)).toBe(false);
    await expect(adapter.client.accessToken()).resolves.toBeUndefined();
  });

  it('keeps the session after a network failure and retries on the next request', async () => {
    const adapter = await signedInAdapter();
    const expired = jest.fn();
    adapter.client.subscribeSessionExpired(expired);
    mockFetch.mockRejectedValueOnce(new TypeError('Network request failed'));

    await expect(adapter.client.accessToken({ forceRefresh: true })).rejects.toMatchObject({
      code: 'refresh_failed',
      retryable: true,
    });
    expect(storedSession()).toMatchObject({ refreshToken: 'refresh_1' });
    expect(expired).not.toHaveBeenCalled();

    mockFetch.mockImplementationOnce(() => tokenResponse('refresh_2'));
    await expect(adapter.client.accessToken({ forceRefresh: true })).resolves.toEqual(
      expect.any(String),
    );
    expect(refreshBodies().map((body) => body['refresh_token'])).toEqual([
      'refresh_1',
      'refresh_1',
    ]);
    expect(storedSession()).toMatchObject({ refreshToken: 'refresh_2' });
  });

  it('signs out locally, then ends the WorkOS session with the sid in the system browser', async () => {
    const adapter = await signedInAdapter();
    mockOpenAuthSession.mockResolvedValueOnce({
      type: 'success' as const,
      url: `${PRODUCT_NAME}://oauth`,
    });

    await expect(adapter.client.signOut()).resolves.toEqual({ providerLogout: 'completed' });

    expect(mockSecureStore.has(SESSION_KEY)).toBe(false);
    await expect(adapter.client.accessToken()).resolves.toBeUndefined();
    expect(mockOpenAuthSession).toHaveBeenCalledWith(
      `https://auth.example.invalid/user_management/sessions/logout?session_id=session_workos&return_to=${encodeURIComponent(`${PRODUCT_NAME}://oauth`)}`,
      `${PRODUCT_NAME}://oauth`,
      { createTask: false },
    );
  });

  it.each<[string, () => Promise<WebBrowser.WebBrowserAuthSessionResult>]>([
    ['the browser cannot reach WorkOS', () => Promise.reject(new Error('offline'))],
    [
      'the user dismisses the browser',
      () => Promise.resolve({ type: WebBrowser.WebBrowserResultType.DISMISS }),
    ],
  ])('drops the local session even when %s', async (_case, outcome) => {
    const adapter = await signedInAdapter();
    mockOpenAuthSession.mockImplementationOnce(outcome);

    await expect(adapter.client.signOut()).resolves.toEqual({ providerLogout: 'failed' });

    expect(mockSecureStore.has(SESSION_KEY)).toBe(false);
    await expect(adapter.client.accessToken()).resolves.toBeUndefined();
    await expect(freshAdapter().client.initialize()).resolves.toBeUndefined();
  });

  it('restores a stored session on a cold start without a token request', async () => {
    await signedInAdapter();
    mockFetch.mockClear();

    const restored = freshAdapter();

    await expect(restored.client.initialize()).resolves.toMatchObject({
      subject: 'user_workos',
      refreshToken: 'refresh_1',
    });
    expect(mockFetch).not.toHaveBeenCalled();
  });

  it('refreshes an expired stored session on a cold start before reporting it', async () => {
    await signedInAdapter();
    advance((LIFETIME_SECONDS + 60) * 1000);
    mockFetch.mockImplementationOnce(() => tokenResponse('refresh_2'));

    const restored = freshAdapter();
    const session = await restored.client.initialize();

    expect(refreshBodies()).toEqual([
      { grant_type: 'refresh_token', client_id: 'client_placeholder', refresh_token: 'refresh_1' },
    ]);
    expect(session).toMatchObject({ refreshToken: 'refresh_2' });
    expect((session?.expiresAt ?? 0) > Date.now()).toBe(true);
    expect(storedSession()).toMatchObject({ refreshToken: 'refresh_2' });
  });
});
{% endif %}