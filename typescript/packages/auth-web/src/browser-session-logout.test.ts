import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { BrowserSessionClient } from './index.js';
import { jsonResponse, problem, required, type Tab } from './test-support/browser-session.js';
import {
  CONFIG,
  sessionCalls,
  setup,
  signIn,
  type Backend,
} from './test-support/session-backend.js';

const END_SESSION_URL = 'https://identity.example.test/realm/logout?id_token_hint=x';

describe('BrowserSessionClient logout', () => {
  it('forces a fresh login after logout until the next callback succeeds', async () => {
    const { browser, server } = setup();
    const tab = browser.tab();
    const client = await signIn(tab);
    server.logout = () => jsonResponse({ endSessionUrl: END_SESSION_URL });

    await expect(client.logout()).resolves.toBe(true);
    expect(tab.navigations.at(-1)).toBe(END_SESSION_URL);
    expect(browser.localStorage.getItem('product:force-login')).not.toBeNull();

    await client.login();
    const authorization = new URL(required(tab.navigations.at(-1)));
    expect(authorization.searchParams.get('prompt')).toBe('login');
    const returned = new BrowserSessionClient(CONFIG, tab.environment);
    tab.setCurrentUrl(
      `https://app.example.test/?code=next&state=${required(authorization.searchParams.get('state'))}`,
    );
    await expect(returned.handleCallback()).resolves.toBe(true);
    expect(browser.localStorage.getItem('product:force-login')).toBeNull();

    await returned.login();
    const plain = new URL(required(tab.navigations.at(-1)));
    expect(plain.searchParams.get('prompt')).toBeNull();
  });

  it('stays on the page when the IdP session is kept, so an account switch can log in', async () => {
    const { browser, server } = setup();
    const tab = browser.tab();
    const client = await signIn(tab);
    server.logout = () => jsonResponse({ endSessionUrl: END_SESSION_URL });
    const navigationsBefore = tab.navigations.length;

    await expect(client.logout({ endIdpSession: false })).resolves.toBe(false);

    expect(sessionCalls(server, 'logout')).toHaveLength(1);
    expect(tab.navigations).toHaveLength(navigationsBefore);
    expect(client.hasSession()).toBe(false);
    await client.login();
    const authorization = new URL(required(tab.navigations.at(-1)));
    expect(authorization.searchParams.get('prompt')).toBe('login');
  });

  it('keeps the fresh-login mark when the backend logout fails', async () => {
    const { browser } = setup();
    const tab = browser.tab();
    const client = await signIn(tab);
    browser.fetch.mockRejectedValueOnce(new TypeError('offline'));

    await expect(client.logout()).rejects.toMatchObject({ code: 'logout_failed' });
    expect(browser.localStorage.getItem('product:force-login')).not.toBeNull();
  });
});

function busy(retryAfter?: string): Response {
  const response = problem(503, 'busy');
  if (retryAfter !== undefined) response.headers.set('retry-after', retryAfter);
  return response;
}

/** Answers with each response in turn and repeats the last one. */
function answers(...responses: Backend['logout'][]): Backend['logout'] {
  let next = 0;
  return () => {
    const response = responses[Math.min(next, responses.length - 1)];
    next += 1;
    return required(response)();
  };
}

/** The backend waits 5 s for its lock and then 10 s for the identity provider. */
const SLOWEST_BACKEND_MS = 15_000;
const ATTEMPT_MS = 20_000;
const TOTAL_MS = 45_000;

function after<T>(milliseconds: number, value: T): Promise<T> {
  return new Promise((resolve) => {
    setTimeout(() => {
      resolve(value);
    }, milliseconds);
  });
}

const ended = () => new Response(null, { status: 204 });

const reload = (tab: Tab) => new BrowserSessionClient(CONFIG, tab.environment);

describe('BrowserSessionClient logout at a busy or unreachable backend', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  async function twoTabs() {
    const context = setup();
    const tab = context.browser.tab();
    const client = await signIn(tab);
    const otherTab = reload(context.browser.tab());
    await otherTab.getAccessToken();
    const events: string[] = [];
    otherTab.onSessionExpired(({ reason }) => events.push(reason));
    client.onSessionExpired(({ reason }) => events.push(`own ${reason}`));
    return { ...context, tab, client, otherTab, events };
  }

  it('waits as long as Retry-After says and then signs out every tab', async () => {
    const { server, client, otherTab, events, tab } = await twoTabs();
    server.logout = answers(() => busy('2'), ended);

    const logout = client.logout();
    await vi.advanceTimersByTimeAsync(1999);
    expect(sessionCalls(server, 'logout')).toHaveLength(1);
    expect(client.hasSession()).toBe(true);
    await vi.advanceTimersByTimeAsync(1);

    await expect(logout).resolves.toBe(false);
    expect(sessionCalls(server, 'logout')).toHaveLength(2);
    expect(client.hasSession()).toBe(false);
    expect(otherTab.hasSession()).toBe(false);
    expect(events).toEqual(['signed_out']);
    expect(reload(tab).hasSession()).toBe(false);
  });

  it.each([
    ['a date', (now: number) => new Date(now + 3000).toUTCString(), 3000],
    ['no header', () => undefined, 1000],
  ])('understands %s', async (_what, header, delay) => {
    const { server, client, now } = await twoTabs();
    server.logout = answers(() => busy(header(now())), ended);

    const logout = client.logout();
    await vi.advanceTimersByTimeAsync(delay - 1);
    expect(sessionCalls(server, 'logout')).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1);

    await expect(logout).resolves.toBe(false);
  });

  it('keeps every tab signed in after the last failure, also after a reload, and can try again', async () => {
    const { server, client, otherTab, events, tab } = await twoTabs();
    server.logout = () => busy('1');
    const onSignedOut = vi.fn();

    const failed = expect(client.logout({ onSignedOut })).rejects.toMatchObject({
      code: 'logout_failed',
      status: 503,
      retryable: true,
    });
    await vi.advanceTimersByTimeAsync(2000);
    await failed;

    expect(sessionCalls(server, 'logout')).toHaveLength(3);
    expect(onSignedOut).not.toHaveBeenCalled();
    expect(client.hasSession()).toBe(true);
    expect(otherTab.hasSession()).toBe(true);
    expect(events).toEqual([]);
    const reloaded = reload(tab);
    expect(reloaded.account()?.subject).toBe('user-1');
    await expect(reloaded.restore()).resolves.toBe(true);

    server.logout = ended;
    await expect(reloaded.logout({ onSignedOut })).resolves.toBe(false);
    expect(onSignedOut).toHaveBeenCalledOnce();
    expect(reload(tab).hasSession()).toBe(false);
    expect(otherTab.hasSession()).toBe(false);
  });

  it('does not wait for a long Retry-After', async () => {
    const { server, client } = await twoTabs();
    server.logout = () => busy('60');

    await expect(client.logout()).rejects.toMatchObject({ code: 'logout_failed', retryable: true });

    expect(sessionCalls(server, 'logout')).toHaveLength(1);
    expect(client.hasSession()).toBe(true);
  });

  it('stays signed in offline', async () => {
    const { browser, client, otherTab, tab } = await twoTabs();
    browser.fetch.mockRejectedValueOnce(new TypeError('offline'));

    await expect(client.logout()).rejects.toMatchObject({ code: 'logout_failed', retryable: true });

    expect(client.hasSession()).toBe(true);
    expect(otherTab.hasSession()).toBe(true);
    expect(reload(tab).hasSession()).toBe(true);
  });

  it('gives up on a backend that does not answer', async () => {
    const { browser, client } = await twoTabs();
    browser.fetch.mockImplementationOnce(
      (_input, init) =>
        new Promise((_resolve, reject) => {
          init?.signal?.addEventListener('abort', () => {
            reject(new DOMException('aborted', 'AbortError'));
          });
        }),
    );

    const failed = expect(client.logout()).rejects.toMatchObject({ code: 'logout_failed' });
    await vi.advanceTimersByTimeAsync(ATTEMPT_MS);

    await failed;
    expect(client.hasSession()).toBe(true);
  });

  it('waits for a backend that needs its lock and the identity provider to answer', async () => {
    const { server, client } = await twoTabs();
    server.logout = () => after(SLOWEST_BACKEND_MS, ended());

    const logout = client.logout();
    await vi.advanceTimersByTimeAsync(SLOWEST_BACKEND_MS);

    await expect(logout).resolves.toBe(false);
  });

  it('ends all attempts within the total limit', async () => {
    const { server, client } = await twoTabs();
    server.logout = () => after(SLOWEST_BACKEND_MS, busy('5'));

    const failed = expect(client.logout()).rejects.toMatchObject({ status: 503, retryable: true });
    await vi.advanceTimersByTimeAsync(TOTAL_MS);

    await failed;
    expect(sessionCalls(server, 'logout')).toHaveLength(2);
    expect(client.hasSession()).toBe(true);
  });

  it('does not wait for the rest of an answer that never comes', async () => {
    const { server, client } = await twoTabs();
    server.logout = () => new Response(new ReadableStream(), { status: 200 });

    const logout = client.logout();
    await vi.advanceTimersByTimeAsync(ATTEMPT_MS);

    await expect(logout).resolves.toBe(false);
    expect(client.hasSession()).toBe(false);
  });

  it('runs one sign-out for a double click', async () => {
    const { server, client, tab } = await twoTabs();
    server.logout = () => jsonResponse({ endSessionUrl: END_SESSION_URL });
    const onSignedOut = vi.fn(() => after(100, undefined));

    const both = Promise.all([client.logout({ onSignedOut }), client.logout({ onSignedOut })]);
    await vi.advanceTimersByTimeAsync(50);
    const whileClosing = client.logout({ onSignedOut });
    await expect(whileClosing).resolves.toBe(false);
    await vi.advanceTimersByTimeAsync(100);

    await expect(both).resolves.toEqual([true, true]);
    expect(sessionCalls(server, 'logout')).toHaveLength(1);
    expect(onSignedOut).toHaveBeenCalledOnce();
    expect(tab.navigations.filter((url) => url === END_SESSION_URL)).toHaveLength(1);
  });

  it('is signed out for the account that asked when another one signs in during the request', async () => {
    const { browser, server, client, events, tab, now } = await twoTabs();
    server.logout = () => after(1000, jsonResponse({ endSessionUrl: END_SESSION_URL }));
    server.exchange = () =>
      jsonResponse({ accessToken: 'next', expiresAt: now() + 300_000, subject: 'user-2' });
    const onSignedOut = vi.fn();

    const logout = client.logout({ onSignedOut });
    await vi.advanceTimersByTimeAsync(500);
    const next = await signIn(browser.tab({ waits: false }));
    await vi.advanceTimersByTimeAsync(500);

    await expect(logout).resolves.toBe(false);
    expect(events).toContain('own account_changed');
    expect(events).not.toContain('signed_out');
    expect(onSignedOut).not.toHaveBeenCalled();
    expect(tab.navigations).not.toContain(END_SESSION_URL);
    await expect(client.accessToken()).resolves.toBe('next');
    expect(next.account()?.subject).toBe('user-2');
    await expect(next.accessToken()).resolves.toBe('next');
  });

  it('sends nothing for an account that was replaced while the sign-out waited for the lock', async () => {
    const { browser, server, client, now } = await twoTabs();
    server.refresh = () =>
      after(
        1000,
        jsonResponse({ accessToken: 'same', expiresAt: now() + 300_000, subject: 'user-1' }),
      );
    server.exchange = () =>
      jsonResponse({ accessToken: 'next', expiresAt: now() + 300_000, subject: 'user-2' });
    const refresh = client.getAccessToken({ forceRefresh: true });

    const onSignedOut = vi.fn();
    const logout = client.logout({ onSignedOut });
    await vi.advanceTimersByTimeAsync(500);
    await signIn(browser.tab({ waits: false }));
    await vi.advanceTimersByTimeAsync(500);

    await expect(logout).resolves.toBe(false);
    expect(onSignedOut).not.toHaveBeenCalled();
    await refresh;
    expect(sessionCalls(server, 'logout')).toHaveLength(0);
    await expect(client.accessToken()).resolves.toBe('next');
  });

  it.each([
    ['the wait', () => busy('2')],
    ['the last attempt', () => after(1500, busy('60'))],
  ])(
    'does not sign out the account that another tab signed in during %s',
    async (_when, answer) => {
      const { browser, server, client, now } = await twoTabs();
      server.logout = answer;
      server.exchange = () =>
        jsonResponse({ accessToken: 'next', expiresAt: now() + 300_000, subject: 'user-2' });

      const onSignedOut = vi.fn();
      const logout = client.logout({ onSignedOut });
      await vi.advanceTimersByTimeAsync(1000);
      await signIn(browser.tab({ waits: false }));
      await vi.advanceTimersByTimeAsync(1000);

      await expect(logout).resolves.toBe(false);
      expect(onSignedOut).not.toHaveBeenCalled();
      expect(sessionCalls(server, 'logout')).toHaveLength(1);
      expect(client.account()?.subject).toBe('user-2');
      await expect(client.accessToken()).resolves.toBe('next');
    },
  );

  it('gives up when another tab holds the lock and never answers', async () => {
    const { browser, server, client } = await twoTabs();
    let release: () => void = () => undefined;
    void browser.locks.request(
      'product:refresh',
      () =>
        new Promise<void>((resolve) => {
          release = resolve;
        }),
    );
    const settled = vi.fn();

    const failed = expect(client.logout().finally(settled)).rejects.toMatchObject({
      code: 'logout_failed',
      retryable: true,
    });
    await vi.advanceTimersByTimeAsync(TOTAL_MS - 1);
    expect(settled).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    await failed;
    release();
    await vi.advanceTimersByTimeAsync(TOTAL_MS);

    expect(sessionCalls(server, 'logout')).toHaveLength(0);
    expect(client.hasSession()).toBe(true);
    const again = client.logout();
    await vi.advanceTimersByTimeAsync(0);
    await expect(again).resolves.toBe(false);
  });

  it('waits for a sign-out that another tab finishes too late for an own attempt', async () => {
    const { server, client, otherTab } = await twoTabs();
    server.logout = answers(
      () => after(SLOWEST_BACKEND_MS, busy('5')),
      () => after(SLOWEST_BACKEND_MS, ended()),
    );
    const onSignedOut = vi.fn();

    const first = client.logout();
    await vi.advanceTimersByTimeAsync(1000);
    const second = otherTab.logout({ onSignedOut });
    await vi.advanceTimersByTimeAsync(TOTAL_MS);

    await expect(first).resolves.toBe(false);
    await expect(second).resolves.toBe(false);
    expect(onSignedOut).toHaveBeenCalledOnce();
    expect(sessionCalls(server, 'logout')).toHaveLength(2);
    expect(otherTab.hasSession()).toBe(false);
  });

  it('lets a refresh that waited for the sign-out end quietly', async () => {
    const { server, client, otherTab, events } = await twoTabs();
    server.logout = answers(() => busy('1'), ended);

    const logout = client.logout();
    await vi.advanceTimersByTimeAsync(1);
    const refresh = otherTab.getAccessToken({ forceRefresh: true });
    const refreshes = sessionCalls(server, 'refresh').length;
    await vi.advanceTimersByTimeAsync(1000);

    await logout;
    await expect(refresh).resolves.toBeUndefined();
    expect(sessionCalls(server, 'refresh')).toHaveLength(refreshes);
    expect(events).toEqual(['signed_out']);
  });

  it('closes local data before it leaves for the IdP', async () => {
    const { server, client, tab } = await twoTabs();
    server.logout = () => jsonResponse({ endSessionUrl: END_SESSION_URL });
    let release: () => void = () => undefined;
    const closed = new Promise<void>((resolve) => {
      release = resolve;
    });

    const logout = client.logout({ onSignedOut: () => closed });
    await vi.advanceTimersByTimeAsync(100);
    expect(client.hasSession()).toBe(false);
    expect(tab.navigations.at(-1)).not.toBe(END_SESSION_URL);
    release();

    await expect(logout).resolves.toBe(true);
    expect(tab.navigations.at(-1)).toBe(END_SESSION_URL);
  });
});
