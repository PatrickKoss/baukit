// @vitest-environment jsdom

import { afterEach, beforeEach, expect, it, vi, type Mock } from 'vitest';

import { ClerkWebClient } from './clerk.js';

interface FakeSdk {
  user: { id: string } | null | undefined;
  report?: (state: { user: { id: string } | null }) => void;
  loaded: boolean;
  readonly load: Mock<() => Promise<void>>;
  readonly getToken: Mock<() => Promise<string | null>>;
  readonly redirectToSignIn: Mock<() => Promise<void>>;
}

const sdk = vi.hoisted((): FakeSdk => ({
  user: undefined,
  loaded: true,
  load: vi.fn(),
  getToken: vi.fn(),
  redirectToSignIn: vi.fn(),
}));
vi.mock('@clerk/clerk-js', () => ({
  Clerk: class {
    load = async () => {
      await sdk.load();
      if (sdk.user !== undefined) sdk.report?.({ user: sdk.user });
    };
    redirectToSignIn = sdk.redirectToSignIn;
    get loaded() {
      return sdk.loaded;
    }
    addListener(listener: (state: { user: { id: string } | null }) => void) {
      sdk.report = listener;
      return () => undefined;
    }
    get user() {
      return sdk.user;
    }
    get session() {
      return sdk.user == null ? sdk.user : { getToken: sdk.getToken, clearCache: () => undefined };
    }
  },
}));

const CLERK_ANSWER_MS = 15_000;

const runtimeError = (code: string) =>
  Object.assign(new Error('token=secret'), { clerkRuntimeError: true, code });

const answer = (status: number, code: string) =>
  Object.assign(new Error('token=secret'), { clerkError: true, status, errors: [{ code }] });

const OUTAGES = [
  ['the browser is offline', runtimeError('clerk_offline')],
  ['the request got no answer', runtimeError('network_error')],
  ['the fetch failed', new TypeError('Failed to fetch')],
  ['Clerk is down', answer(503, 'internal_error')],
  ['Clerk limits the calls', answer(429, 'too_many_requests')],
  ['a proxy answers 401', answer(401, 'blocked')],
] as const;

const REFUSALS = [
  ['the session ended', answer(401, 'signed_out')],
  ['the client is unknown', answer(401, 'client_not_found')],
] as const;

function newClient() {
  const client = new ClerkWebClient({
    publishableKey: 'pk_test',
    redirectUri: 'https://app.test',
  });
  const reasons: string[] = [];
  client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
  return { client, reasons };
}

beforeEach(() => {
  vi.useFakeTimers();
  localStorage.clear();
  sdk.loaded = true;
  sdk.user = { id: 'alice' };
  sdk.load.mockReset().mockResolvedValue();
  sdk.getToken.mockReset().mockResolvedValue('clerk-token');
  sdk.redirectToSignIn.mockReset().mockResolvedValue();
});

afterEach(() => {
  vi.useRealTimers();
});

it.each(OUTAGES)('offers a retry when the SDK cannot load and %s', async (_why, cause) => {
  const { client, reasons } = newClient();
  sdk.load.mockRejectedValue(cause);

  const failure = { name: 'OidcError', code: 'refresh_failed', retryable: true };
  await expect(client.handleCallback()).rejects.toMatchObject(failure);
  await expect(client.accessToken()).rejects.toMatchObject(failure);
  await expect(client.login()).rejects.toMatchObject({
    name: 'OidcError',
    code: 'authorization_failed',
    retryable: true,
  });

  sdk.load.mockResolvedValue();
  await expect(client.handleCallback()).resolves.toBe(true);
  await expect(client.accessToken()).resolves.toBe('clerk-token');
  expect(reasons).toEqual([]);
});

it.each(OUTAGES)('keeps the account without a token when %s', async (_why, cause) => {
  const { client, reasons } = newClient();
  await client.handleCallback();
  sdk.getToken.mockRejectedValueOnce(cause);

  await expect(client.accessToken()).rejects.toMatchObject({
    name: 'OidcError',
    code: 'refresh_failed',
    retryable: true,
    message: 'OIDC token refresh failed.',
  });

  expect(client.hasSession()).toBe(true);
  expect(reasons).toEqual([]);
  await expect(client.accessToken()).resolves.toBe('clerk-token');
});

it.each([...REFUSALS, ['the session is gone', answer(404, 'resource_not_found')] as const])(
  'ends the session when a token request says that %s',
  async (_why, cause) => {
    const { client, reasons } = newClient();
    await client.handleCallback();
    sdk.getToken.mockRejectedValueOnce(cause);

    await expect(client.accessToken()).resolves.toBeUndefined();

    expect(client.hasSession()).toBe(false);
    expect(reasons).toEqual(['refresh_rejected']);
  },
);

it.each(REFUSALS)('is signed out when the SDK load says that %s', async (_why, cause) => {
  const { client } = newClient();
  sdk.user = undefined;
  sdk.load.mockRejectedValue(cause);

  await expect(client.handleCallback()).resolves.toBe(false);
  await expect(client.accessToken()).resolves.toBeUndefined();
  await expect(client.login()).rejects.toMatchObject({
    code: 'authorization_failed',
    retryable: false,
  });
});

it('reports a sign-in page that does not open', async () => {
  const { client } = newClient();
  sdk.redirectToSignIn.mockRejectedValueOnce(runtimeError('network_error'));

  await expect(client.login()).rejects.toMatchObject({
    code: 'authorization_failed',
    retryable: true,
  });
});

it.each(['load', 'getToken'] as const)('stops waiting for a %s that never ends', async (call) => {
  const { client } = newClient();
  sdk[call].mockReturnValue(new Promise<never>(() => undefined));

  const token = expect(client.accessToken()).rejects.toMatchObject({
    code: 'refresh_failed',
    retryable: true,
  });
  await vi.advanceTimersByTimeAsync(CLERK_ANSWER_MS);
  await token;
});

it('leaves the next account alone when the token request of the last one fails', async () => {
  const { client, reasons } = newClient();
  await client.handleCallback();
  sdk.getToken.mockImplementationOnce(() => {
    sdk.user = { id: 'bob' };
    sdk.report?.({ user: sdk.user });
    return Promise.reject(answer(401, 'signed_out'));
  });

  await expect(client.accessToken()).resolves.toBeUndefined();

  expect(client.hasSession()).toBe(true);
  expect(reasons).toEqual(['account_changed']);
});

it('names the last account while Clerk cannot be reached', async () => {
  await newClient().client.handleCallback();
  const { client, reasons } = newClient();
  sdk.user = undefined;
  sdk.load.mockRejectedValueOnce(runtimeError('clerk_offline'));

  await expect(client.handleCallback()).rejects.toMatchObject({ retryable: true });
  expect(client.account()?.subject).toBe('alice');
  expect(client.hasSession()).toBe(true);

  sdk.user = { id: 'bob' };
  await expect(client.handleCallback()).resolves.toBe(true);
  expect(client.account()?.subject).toBe('bob');
  expect(reasons).toEqual(['account_changed']);
});

it.each([
  ['reports nobody', () => (sdk.user = null)],
  ['refuses the session', () => sdk.load.mockRejectedValueOnce(answer(401, 'signed_out'))],
])('forgets the last account once Clerk %s', async (_what, prepare) => {
  await newClient().client.handleCallback();
  sdk.user = undefined;
  prepare();
  const { client, reasons } = newClient();

  await expect(client.handleCallback()).resolves.toBe(false);
  expect(client.hasSession()).toBe(false);
  expect(client.account()).toBeUndefined();
  expect(reasons).toEqual(['signed_out']);
});

it('offers a retry when the SDK returns offline without being loaded', async () => {
  const { client } = newClient();
  sdk.loaded = false;

  await expect(client.handleCallback()).rejects.toMatchObject({ retryable: true });
});
