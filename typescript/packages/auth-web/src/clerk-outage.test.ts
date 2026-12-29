// @vitest-environment jsdom

import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import type { ClerkWebClient } from './clerk.js';

/** These tests run Clerk's own SDK, because they depend on what it reports without an answer. */

const PUBLISHABLE_KEY = `pk_live_${btoa('clerk.app.test$')}`;
const ACCOUNT_KEY = `baukit-clerk:${PUBLISHABLE_KEY}:account`;
const SIGN_IN_URL = 'https://accounts.app.test/sign-in';
const LONGEST_WAIT_MS = 60_000;
const STEP_MS = 100;
const HOUR_S = 3_600;

type Answer = () => Promise<Response>;

const json = (status: number, body: unknown): Promise<Response> =>
  Promise.resolve(
    new Response(JSON.stringify(body), {
      status,
      headers: { 'content-type': 'application/json' },
    }),
  );

const ENVIRONMENT = {
  object: 'environment',
  id: 'environment_1',
  auth_config: { object: 'auth_config', id: 'auth_config_1', single_session_mode: true },
  display_config: { object: 'display_config', id: 'display_config_1', sign_in_url: SIGN_IN_URL },
  user_settings: { attributes: {}, social: {}, actions: {}, sign_in: {}, sign_up: {} },
};

function tokenOf(subject: string): string {
  const now = Math.floor(Date.now() / 1_000);
  const claims = { sub: subject, sid: 'session_1', iat: now, exp: now + HOUR_S };
  const encode = (part: object): string => btoa(JSON.stringify(part)).replace(/=+$/u, '');
  return `${encode({ alg: 'RS256', typ: 'JWT' })}.${encode(claims)}.c2lnbmF0dXJl`;
}

function clientOf(subject: string) {
  const token = { object: 'token', jwt: tokenOf(subject) };
  const user = { object: 'user', id: subject, organization_memberships: [] };
  const session = {
    object: 'session',
    id: 'session_1',
    status: 'active',
    user,
    public_user_data: { user_id: subject },
    last_active_token: token,
  };
  return {
    object: 'client',
    id: 'client_1',
    sessions: [session],
    last_active_session_id: 'session_1',
  };
}

const unreachable: Answer = () => Promise.reject(new TypeError('Failed to fetch'));

const signedIn =
  (subject: string) =>
  (path: string): Promise<Response> => {
    if (path.endsWith('/environment')) return json(200, ENVIRONMENT);
    if (path.endsWith('/tokens')) return json(200, { object: 'token', jwt: tokenOf(subject) });
    return json(200, { response: clientOf(subject), client: null });
  };

const signedOut = (path: string): Promise<Response> =>
  json(200, path.endsWith('/environment') ? ENVIRONMENT : { response: null, client: null });

let answer: (path: string) => Promise<Response>;

/** The hashes that the SDK asked the browser for. They take real time, on another thread. */
const hashes = new Set<Promise<ArrayBuffer>>();

function followHashes(): void {
  hashes.clear();
  const digest = crypto.subtle.digest.bind(crypto.subtle);
  vi.spyOn(crypto.subtle, 'digest').mockImplementation((algorithm, data) => {
    const hash = digest(algorithm, data);
    hashes.add(hash);
    return hash;
  });
}

/**
 * Moves the clock of the test until the SDK is through with its own waits. The clock stands still
 * while a hash is due, because it passes every time limit within a few real milliseconds.
 */
async function settled<T>(work: Promise<T>): Promise<T> {
  const progress = { isDone: false };
  const done = (): void => {
    progress.isDone = true;
  };
  work.then(done, done);
  for (let waited = 0; !progress.isDone && waited < LONGEST_WAIT_MS; waited += STEP_MS) {
    await Promise.all(hashes);
    await vi.advanceTimersByTimeAsync(STEP_MS);
    await new Promise((resolve) => {
      const { port1, port2 } = new MessageChannel();
      port1.onmessage = resolve;
      port2.postMessage(undefined);
    });
  }
  return work;
}

function forgetCookies(): void {
  for (const cookie of document.cookie.split('; ')) {
    document.cookie = `${cookie.replace(/=.*/u, '')}=; expires=Thu, 01 Jan 1970 00:00:00 GMT; path=/`;
  }
}

/** A new page of the app. The SDK keeps its client in a module, so each page loads it anew. */
async function openApp() {
  vi.resetModules();
  const { ClerkWebClient: Client } = await import('./clerk.js');
  const client: ClerkWebClient = new Client({
    publishableKey: PUBLISHABLE_KEY,
    redirectUri: 'https://app.test',
  });
  const reasons: string[] = [];
  client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
  return { client, reasons };
}

/** A page of a browser in which Alice signed in before. */
async function openAsAlice(first: (path: string) => Promise<Response>) {
  localStorage.setItem(ACCOUNT_KEY, JSON.stringify({ subject: 'alice', signedInAt: Date.now() }));
  answer = first;
  return openApp();
}

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval', 'Date'],
  });
  followHashes();
  localStorage.clear();
  forgetCookies();
  vi.stubGlobal(
    'fetch',
    vi.fn((url: URL | string) => answer(new URL(url).pathname)),
  );
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const OUTAGES = [
  ['no request gets through', unreachable],
  ['Clerk answers 503', () => json(503, { errors: [{ code: 'internal_error' }] })],
  ['no answer comes', () => new Promise<never>(() => undefined)],
] as const;

it.each(OUTAGES)(
  'keeps the account of a browser without the cookie while %s',
  async (_, outage) => {
    const { client, reasons } = await openAsAlice(outage);

    await expect(settled(client.handleCallback())).rejects.toMatchObject({
      code: 'refresh_failed',
      retryable: true,
    });
    await expect(settled(client.logout())).rejects.toMatchObject({ code: 'logout_failed' });

    expect(client.account()?.subject).toBe('alice');
    expect(client.hasSession()).toBe(true);
    expect(reasons).toEqual([]);
  },
);

it('goes on with the session once Clerk answers', async () => {
  const { client, reasons } = await openAsAlice(unreachable);
  await expect(settled(client.accessToken())).rejects.toMatchObject({ retryable: true });

  answer = signedIn('alice');
  await expect(settled(client.accessToken())).resolves.toEqual(expect.any(String));
  await expect(settled(client.handleCallback())).resolves.toBe(true);
  expect(reasons).toEqual([]);
});

it('tells when Clerk answers with another account', async () => {
  const { client, reasons } = await openAsAlice(unreachable);
  await expect(settled(client.handleCallback())).rejects.toMatchObject({ retryable: true });

  answer = signedIn('bob');
  await expect(settled(client.handleCallback())).resolves.toBe(true);
  expect(client.account()?.subject).toBe('bob');
  expect(reasons).toEqual(['account_changed']);
});

it('signs out once Clerk answers that nobody is signed in', async () => {
  const { client, reasons } = await openAsAlice(unreachable);
  await expect(settled(client.handleCallback())).rejects.toMatchObject({ retryable: true });

  answer = signedOut;
  await expect(settled(client.handleCallback())).resolves.toBe(false);
  expect(client.account()).toBeUndefined();
  expect(client.hasSession()).toBe(false);
  expect(reasons).toEqual(['signed_out']);
});

it('stays signed in with the cookie of Clerk while Clerk cannot be reached', async () => {
  document.cookie = `__session=${tokenOf('alice')}; path=/`;
  const { client, reasons } = await openAsAlice(unreachable);

  await expect(settled(client.handleCallback())).resolves.toBe(true);
  expect(client.account()?.subject).toBe('alice');
  expect(reasons).toEqual([]);
});

it('has no session in a browser in which nobody signed in', async () => {
  answer = signedOut;
  const { client, reasons } = await openApp();

  await expect(settled(client.handleCallback())).resolves.toBe(false);
  expect(client.account()).toBeUndefined();
  expect(reasons).toEqual([]);
});
