// @vitest-environment jsdom

import type * as AuthKit from '@workos-inc/authkit-js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { fakeLocks } from './test-support/browser-session.js';
import { WorkOsWebClient } from './workos.js';

const page = vi.hoisted((): { close: () => void } => ({ close: () => undefined }));
vi.mock('@workos-inc/authkit-js', async (importOriginal) => {
  const original = await importOriginal<typeof AuthKit>();
  return {
    ...original,
    createClient: async (...parameters: Parameters<typeof original.createClient>) => {
      const sdk = await original.createClient(...parameters);
      page.close = () => {
        sdk.dispose();
      };
      return sdk;
    },
  };
});

const APP = `${window.location.origin}/`;
const SECOND_MS = 1_000;
const TOKEN_LIFETIME_S = 300;
const VENDOR_ANSWER_MS = 15_000;

function unsignedToken(claims: object): string {
  const encoded = [{ alg: 'none' }, claims].map((part) =>
    btoa(JSON.stringify(part)).replace(/=+$/u, ''),
  );
  return `${encoded.join('.')}.signature`;
}

function session(user: string): Response {
  const now = Math.floor(Date.now() / SECOND_MS);
  return Response.json({
    user: { id: user },
    access_token: unsignedToken({ sub: user, sid: 's', iat: now, exp: now + TOKEN_LIFETIME_S }),
    refresh_token: 'refresh',
  });
}

const server = vi.fn<(url: string, init?: RequestInit) => Promise<Response>>();
const answers = (answer: () => Response) =>
  server.mockImplementation(() => Promise.resolve(answer()));

const RETRYABLE = { name: 'OidcError', code: 'refresh_failed', retryable: true };
const OUTAGES = [
  ['no request gets through', () => Promise.reject(new TypeError('Failed to fetch'))],
  ['WorkOS is down', () => Promise.resolve(new Response('{}', { status: 503 }))],
  ['WorkOS limits the calls', () => Promise.resolve(new Response('{}', { status: 429 }))],
] as const;

/** The SDK keeps its session in module state, which outlives a client without `dispose`. */
function openPage() {
  page.close();
  const client = new WorkOsWebClient({ clientId: 'client_app', redirectUri: APP });
  const reasons: string[] = [];
  client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
  const told: Error[] = [];
  client.subscribeFailure((failure) => told.push(failure));
  return { client, reasons, told };
}

function addWebLocks() {
  const locks = fakeLocks();
  const request = (name: string, _options: LockOptions, work: () => Promise<unknown>) =>
    locks.request(name, work);
  Object.defineProperty(window.navigator, 'locks', { configurable: true, value: { request } });
}

async function signIn(user: string) {
  sessionStorage.setItem('workos:code-verifier', 'verifier');
  window.history.replaceState(null, '', '/?code=one-time&state=%7B%7D');
  answers(() => session(user));
  await openPage().client.handleCallback();
}

beforeEach(async () => {
  vi.stubGlobal('fetch', server);
  addWebLocks();
  await signIn('alice');
});
afterEach(() => {
  page.close();
  Reflect.deleteProperty(window.navigator, 'locks');
  vi.useRealTimers();
  vi.unstubAllGlobals();
  sessionStorage.clear();
  localStorage.clear();
});

describe('a page load with the AuthKit SDK', () => {
  it.each(OUTAGES)('keeps the account and offers a retry when %s', async (_why, outage) => {
    server.mockImplementation(outage);
    const { client, reasons } = openPage();

    await expect(client.handleCallback()).rejects.toMatchObject(RETRYABLE);
    await expect(client.accessToken()).rejects.toMatchObject(RETRYABLE);
    expect(client.hasSession()).toBe(true);
    expect(client.account()?.subject).toBe('alice');

    answers(() => session('alice'));
    await expect(client.accessToken()).resolves.toMatch(/\.signature$/u);
    expect(client.hasSession()).toBe(true);
    expect(reasons).toEqual([]);
  });

  it('stops waiting for an answer that never comes', async () => {
    vi.useFakeTimers();
    server.mockReturnValue(new Promise<never>(() => undefined));
    const { client } = openPage();

    const start = expect(client.handleCallback()).rejects.toMatchObject(RETRYABLE);
    await vi.advanceTimersByTimeAsync(VENDOR_ANSWER_MS);
    await start;
  });

  it('ends the account of the last visit when WorkOS refuses the session', async () => {
    answers(() => new Response('{"error":"invalid_grant"}', { status: 400 }));
    const { client, reasons } = openPage();

    await expect(client.handleCallback()).resolves.toBe(false);
    expect(client.hasSession()).toBe(false);
    expect(client.account()).toBeUndefined();
    expect(reasons).toEqual(['refresh_rejected']);
  });

  it('ends the account it named when WorkOS refuses the session after the outage', async () => {
    server.mockRejectedValue(new TypeError('Failed to fetch'));
    const { client, reasons } = openPage();
    await expect(client.handleCallback()).rejects.toMatchObject(RETRYABLE);

    answers(() => new Response('{"error":"invalid_grant"}', { status: 400 }));
    await expect(client.accessToken()).resolves.toBeUndefined();
    expect(client.account()).toBeUndefined();
    expect(reasons).toEqual(['refresh_rejected']);
  });

  it('ends the account untold when a firewall answers 403, which the SDK does not tell apart', async () => {
    server.mockImplementation(() =>
      Promise.resolve(new Response('<html></html>', { status: 403 })),
    );
    const { client, reasons, told } = openPage();

    await expect(client.accessToken()).resolves.toBeUndefined();
    expect(client.hasSession()).toBe(false);
    expect(reasons).toEqual(['refresh_rejected']);
    expect(told).toEqual([]);
  });

  it('reports another account that comes back after the outage', async () => {
    server.mockRejectedValue(new TypeError('Failed to fetch'));
    const { client, reasons } = openPage();
    await expect(client.handleCallback()).rejects.toMatchObject(RETRYABLE);

    answers(() => session('bob'));
    await expect(client.accessToken()).resolves.toBeUndefined();
    expect(reasons).toEqual(['account_changed']);
    expect(client.account()?.subject).toBe('bob');
  });

  it('does not claim a sign-out that WorkOS could not hear of', async () => {
    server.mockRejectedValue(new TypeError('Failed to fetch'));
    const { client } = openPage();
    await expect(client.handleCallback()).rejects.toMatchObject(RETRYABLE);

    await expect(client.logout()).rejects.toMatchObject({ code: 'logout_failed', retryable: true });
    expect(client.account()?.subject).toBe('alice');
  });
});

describe('a failure that the client hides behind its retries', () => {
  const wrongShape = () => Response.json({ access_token: 'token-secret', refresh_token: 'secret' });

  it('is told once when the answer has the wrong shape', async () => {
    answers(wrongShape);
    const { client, told } = openPage();

    await expect(client.handleCallback()).rejects.toMatchObject(RETRYABLE);
    await expect(client.accessToken()).rejects.toMatchObject(RETRYABLE);
    await expect(client.accessToken()).rejects.toMatchObject(RETRYABLE);
    expect(told.map(({ name }) => name)).toEqual(['TypeError']);
    expect(told[0]?.stack).toMatch(/\n\s*at /u);
    expect(`${String(told[0])} ${told[0]?.stack ?? ''}`).not.toContain('secret');

    answers(() => session('alice'));
    await expect(client.accessToken()).resolves.toMatch(/\.signature$/u);
  });

  it.each([
    ...OUTAGES,
    ['a login page answers', () => Promise.resolve(new Response('<html>Sign in</html>'))],
    [
      'WorkOS refuses the session',
      () => Promise.resolve(new Response('{"error":"invalid_grant"}', { status: 400 })),
    ],
  ] as const)('is not told when %s', async (_why, outage) => {
    server.mockImplementation(outage);
    const { client, told } = openPage();
    await client.handleCallback().catch(() => undefined);
    await client.accessToken().catch(() => undefined);
    expect(told).toEqual([]);
  });

  it('is told when the SDK cannot start', async () => {
    const client = new WorkOsWebClient({ clientId: '', redirectUri: APP });
    const told = vi.fn<(failure: Error) => void>();
    client.subscribeFailure(told);
    await expect(client.handleCallback()).rejects.toMatchObject(RETRYABLE);
    await expect(client.login()).rejects.toMatchObject({ code: 'authorization_failed' });
    expect(told.mock.calls.map(([failure]) => failure.name)).toEqual([
      'NoClientIdProvidedException',
    ]);
  });
});

describe('when another tab signs in another account', () => {
  const saved = 'baukit-workos:client_app:account';

  async function openAsAlice() {
    const page = openPage();
    await page.client.handleCallback();
    return page;
  }

  function signInBobInAnotherTab() {
    localStorage.setItem(saved, JSON.stringify({ subject: 'bob', signedInAt: Date.now() }));
  }

  it.each(OUTAGES)('hands out no token of the one before when %s', async (_why, outage) => {
    const { client, reasons } = await openAsAlice();
    server.mockImplementation(outage);

    signInBobInAnotherTab();
    window.dispatchEvent(new StorageEvent('storage', { key: saved }));

    expect(reasons).toEqual(['account_changed']);
    expect(client.account()?.subject).toBe('bob');
    await expect(client.accessToken()).rejects.toMatchObject(RETRYABLE);

    answers(() => session('bob'));
    const [, claims = ''] = (await client.accessToken())?.split('.') ?? [];
    expect(atob(claims)).toContain('"sub":"bob"');
    expect(reasons).toEqual(['account_changed']);
  });

  it('notices it at the next token call without an event of the browser', async () => {
    const { client, reasons } = await openAsAlice();
    server.mockRejectedValue(new TypeError('Failed to fetch'));

    signInBobInAnotherTab();

    await expect(client.accessToken()).resolves.toBeUndefined();
    expect(reasons).toEqual(['account_changed']);
    await expect(client.accessToken()).rejects.toMatchObject(RETRYABLE);
  });

  it('does not end the session of the one before with a sign-out of the new one', async () => {
    const { client } = await openAsAlice();
    signInBobInAnotherTab();
    window.dispatchEvent(new StorageEvent('storage', { key: saved }));
    server.mockClear();

    await expect(client.logout()).rejects.toMatchObject({ code: 'logout_failed', retryable: true });

    expect(server).not.toHaveBeenCalled();
    expect(client.account()?.subject).toBe('bob');
  });

  it('keeps the account when the browser reports another change', async () => {
    const { client, reasons } = await openAsAlice();
    window.dispatchEvent(new StorageEvent('storage', { key: 'theme' }));
    expect(reasons).toEqual([]);
    await expect(client.accessToken()).resolves.toMatch(/\.signature$/u);
  });
});
