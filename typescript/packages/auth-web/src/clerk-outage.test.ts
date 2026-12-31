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

function clientOf(subject: string, status = 'active', hasToken = true) {
  const token = { object: 'token', jwt: tokenOf(subject) };
  const user = { object: 'user', id: subject, organization_memberships: [] };
  const session = {
    object: 'session',
    id: 'session_1',
    status,
    user,
    public_user_data: { user_id: subject },
    last_active_token: hasToken ? token : null,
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
  (subject: string, status = 'active', hasToken = true) =>
  (path: string): Promise<Response> => {
    if (path.endsWith('/environment')) return json(200, ENVIRONMENT);
    if (path.endsWith('/tokens')) return json(200, { object: 'token', jwt: tokenOf(subject) });
    const client = clientOf(subject, status, hasToken);
    if (path.endsWith('/touch')) return json(200, { response: client.sessions[0], client });
    return json(200, { response: client, client: null });
  };

const signedOut = (path: string): Promise<Response> =>
  json(200, path.endsWith('/environment') ? ENVIRONMENT : { response: null, client: null });

const after = (delayMs: number): Promise<void> =>
  new Promise((resolve) => {
    setTimeout(resolve, delayMs);
  });

/** The network returns while the page loads, and Clerk answers about the client before the environment. */
function returningNetwork(online: (path: string) => Promise<Response>) {
  const CLIENT_MS = 8_000;
  const ENVIRONMENT_MS = 9_000;
  const start = Date.now();
  return async (path: string): Promise<Response> => {
    const asked = Date.now() - start;
    const isEnvironment = path.endsWith('/environment');
    if (!isEnvironment && asked === 0) return new Promise<never>(() => undefined);
    await after(Math.max(0, (isEnvironment ? ENVIRONMENT_MS : CLIENT_MS) - asked));
    return online(path);
  };
}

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

const channels = new Set<BroadcastChannel>();

/** The pages of earlier tests share the browser, and their SDKs would act as other tabs do. */
function followChannels(): void {
  vi.stubGlobal(
    'BroadcastChannel',
    class extends BroadcastChannel {
      public constructor(name: string) {
        super(name);
        channels.add(this);
      }
    },
  );
}

function forgetCookies(): void {
  for (const cookie of document.cookie.split('; ')) {
    document.cookie = `${cookie.replace(/=.*/u, '')}=; expires=Thu, 01 Jan 1970 00:00:00 GMT; path=/`;
  }
}

const pages = { count: 0 };

/**
 * A new page of the app. The SDK keeps its client and its events in its module, and `vi.resetModules()`
 * does not load a dependency anew, so each page loads the SDK from an address of its own.
 */
async function openApp() {
  vi.resetModules();
  pages.count += 1;
  const sdk = `${import.meta.resolve('@clerk/clerk-js')}?page=${String(pages.count)}`;
  vi.doMock('@clerk/clerk-js', () => import(/* @vite-ignore */ sdk));
  const { ClerkWebClient: Client } = await import('./clerk.js');
  const client: ClerkWebClient = new Client({
    publishableKey: PUBLISHABLE_KEY,
    redirectUri: 'https://app.test',
  });
  const reasons: string[] = [];
  client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
  const told: string[] = [];
  client.subscribeFailure(({ name }) => told.push(name));
  return { client, reasons, told };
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
  followChannels();
  localStorage.clear();
  forgetCookies();
  vi.stubGlobal(
    'fetch',
    vi.fn((url: URL | string) => answer(new URL(url).pathname)),
  );
});

afterEach(() => {
  for (const channel of channels) channel.close();
  channels.clear();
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

const page = () => Promise.resolve(new Response('<html></html>', { status: 403 }));
const hostInvalid = () => json(400, { errors: [{ code: 'host_invalid' }] });

it.each([
  [
    'a refusal of Clerk at the first load',
    hostInvalid,
    [expect.stringMatching(/ 400 host_invalid$/u)],
  ],
  ['nothing when no request gets through', unreachable, []],
  ['nothing when a firewall answers with a page, which the SDK reports without a status', page, []],
])('tells about %s', async (_, first, expected) => {
  const { client, told } = await openAsAlice((path) =>
    path.endsWith('/environment') ? json(200, ENVIRONMENT) : first(),
  );
  for (let attempt = 0; attempt < 2; attempt += 1) {
    await expect(settled(client.handleCallback())).rejects.toMatchObject({ retryable: true });
  }
  expect(told).toEqual(expected);
});

it('tells at the second attempt about a client of the wrong shape, which the SDK hides at the first', async () => {
  const { client, told } = await openAsAlice((path) =>
    json(200, path.endsWith('/environment') ? ENVIRONMENT : { response: { sessions: 7 } }),
  );
  await expect(settled(client.handleCallback())).rejects.toMatchObject({ retryable: true });
  expect(told).toEqual([]);
  await expect(settled(client.handleCallback())).rejects.toMatchObject({ retryable: true });
  expect(told).toEqual(['TypeError']);
});

it('goes on with the session once Clerk answers', async () => {
  const { client, reasons } = await openAsAlice(unreachable);
  await expect(settled(client.accessToken())).rejects.toMatchObject({ retryable: true });

  answer = signedIn('alice');
  await expect(settled(client.accessToken())).resolves.toEqual(expect.any(String));
  await expect(settled(client.handleCallback())).resolves.toBe(true);
  expect(reasons).toEqual([]);
});

const never: Answer = () => new Promise<never>(() => undefined);
const VENDOR_STEP_MS = 45_000;

/** Clerk lists the session, and only one kind of request gets no answer. */
const signedInWithout =
  (path: string) =>
  (asked: string): Promise<Response> =>
    asked.endsWith(path) ? never() : signedIn('alice', 'active', path !== '/tokens')(asked);

it.each([
  ['the start', [], never],
  ['the environment', [], signedInWithout('/environment')],
  ['the activation of the session', [unreachable], signedInWithout('/touch')],
  ['the token of the activation', [unreachable], signedInWithout('/tokens')],
  ['the first token', [], signedInWithout('/tokens')],
] as const)(
  'goes on with the session when a request for %s never ends',
  async (_, before, hanging) => {
    // The SDK activates a session at Clerk only in a tab with the focus.
    vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    const { client, reasons } = await openAsAlice(before[0] ?? hanging);
    if (before.length > 0) {
      await expect(settled(client.accessToken())).rejects.toMatchObject({ retryable: true });
      answer = hanging;
    }
    await expect(settled(client.accessToken())).rejects.toMatchObject({ retryable: true });

    answer = signedIn('alice');
    await settled(after(VENDOR_STEP_MS));

    await expect(settled(client.accessToken())).resolves.toEqual(expect.any(String));
    expect(client.account()?.subject).toBe('alice');
    expect(reasons).toEqual([]);
  },
);

it.each([16_000, 20_000, 40_000])(
  'gets a token although each answer for one takes %i ms',
  async (delayMs) => {
    const online = signedIn('alice', 'active', false);
    const { client, reasons } = await openAsAlice(async (path) => {
      if (path.endsWith('/tokens')) await after(delayMs);
      return online(path);
    });

    const ANSWER_MS = 15_000;
    for (let waited = ANSWER_MS; waited < delayMs; waited += ANSWER_MS) {
      await expect(settled(client.accessToken())).rejects.toMatchObject({ retryable: true });
    }
    await expect(settled(client.accessToken())).resolves.toEqual(expect.any(String));
    expect(reasons).toEqual([]);
  },
);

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

it.each(['active', 'pending'])(
  'goes on with the %s session when the network returns while the page loads',
  async (status) => {
    const { client, reasons } = await openAsAlice(returningNetwork(signedIn('alice', status)));

    await expect(settled(client.handleCallback())).resolves.toBe(true);
    await expect(settled(client.accessToken())).resolves.toEqual(expect.any(String));
    expect(client.account()?.subject).toBe('alice');
    expect(reasons).toEqual([]);
  },
);

it('signs out when the network returns while the page loads and the session has ended', async () => {
  const { client, reasons } = await openAsAlice(returningNetwork(signedIn('alice', 'ended')));

  await expect(settled(client.handleCallback())).resolves.toBe(false);
  expect(client.account()).toBeUndefined();
  expect(reasons).toEqual(['signed_out']);
});

/** A page whose sign-out failed, because Clerk could not be reached. */
async function openAfterFailedLogout() {
  const page = await openAsAlice(signedIn('alice'));
  await expect(settled(page.client.handleCallback())).resolves.toBe(true);
  answer = unreachable;
  await expect(settled(page.client.logout())).rejects.toMatchObject({ code: 'logout_failed' });
  answer = signedIn('alice');
  return page;
}

it('stays signed in after a failed sign-out until the next one ends the session', async () => {
  const { client, reasons } = await openAfterFailedLogout();

  for (let call = 0; call < 2; call += 1) {
    await expect(settled(client.accessToken({ forceRefresh: true }))).resolves.toEqual(
      expect.any(String),
    );
    expect(client.account()?.subject).toBe('alice');
  }
  await expect(settled(client.handleCallback())).resolves.toBe(true);

  answer = signedIn('alice', 'removed');
  await expect(settled(client.logout())).resolves.toBe(true);
  expect(client.account()).toBeUndefined();
  expect(reasons).toEqual([]);
});

it('tells when Clerk refuses the session after a failed sign-out', async () => {
  const { client, reasons } = await openAfterFailedLogout();

  answer = () => json(401, { errors: [{ code: 'authentication_invalid' }] });
  await expect(settled(client.accessToken({ forceRefresh: true }))).resolves.toBeUndefined();
  expect(client.account()).toBeUndefined();
  expect(reasons).toEqual(['refresh_rejected']);
});

/** What another tab of Clerk sends when it signs out. */
async function signOutInOtherTab(): Promise<void> {
  const channel = new BroadcastChannel('clerk');
  channel.postMessage({ type: 'signout' });
  await settled(after(LONGEST_WAIT_MS / 2));
}

it('signs out with another tab', async () => {
  const { client, reasons } = await openAsAlice(signedIn('alice'));
  await expect(settled(client.handleCallback())).resolves.toBe(true);

  answer = signedIn('alice', 'removed');
  await signOutInOtherTab();
  expect(client.account()).toBeUndefined();
  expect(reasons).toEqual(['signed_out']);
});

it('stays signed in when another tab fails to sign out because Clerk has an error', async () => {
  const { client, reasons } = await openAsAlice(signedIn('alice'));
  await expect(settled(client.handleCallback())).resolves.toBe(true);

  answer = () => json(500, { errors: [{ code: 'internal_error' }] });
  await signOutInOtherTab();
  answer = signedIn('alice');
  await expect(settled(client.accessToken({ forceRefresh: true }))).resolves.toEqual(
    expect.any(String),
  );
  expect(client.account()?.subject).toBe('alice');
  expect(reasons).toEqual([]);
});

it.each([
  ['the last active session', 'session_2', 'bob'],
  ['the first session when the last active one is gone', 'session_3', 'alice'],
])('goes on with %s of several, as the SDK does', async (_, lastActive, expected) => {
  const { client } = await openAsAlice(unreachable);
  await expect(settled(client.accessToken())).rejects.toMatchObject({ retryable: true });
  const sessionOf = (subject: string, id: string) =>
    clientOf(subject).sessions.map((session) => ({ ...session, id }));
  const several = {
    ...clientOf('alice'),
    sessions: [...sessionOf('alice', 'session_1'), ...sessionOf('bob', 'session_2')],
    last_active_session_id: lastActive,
  };
  answer = (path) =>
    path.endsWith('/client')
      ? json(200, { response: several, client: null })
      : signedIn(expected)(path);

  await expect(settled(client.handleCallback())).resolves.toBe(true);
  expect(client.account()?.subject).toBe(expected);
});
