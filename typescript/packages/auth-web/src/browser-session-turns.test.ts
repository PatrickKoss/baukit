import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { BrowserSessionClient, type SessionExpiredReason } from './index.js';
import { ChannelHub, jsonResponse, problem, type Tab } from './test-support/browser-session.js';
import {
  CONFIG,
  LIFETIME_MS,
  returnFromLogin,
  sessionCalls,
  setup,
  signIn,
  type Backend,
} from './test-support/session-backend.js';

const ATTEMPT_MS = 20_000;
const TOTAL_MS = 45_000;
const TEN_MINUTES_MS = 600_000;

const ended = () => new Response(null, { status: 204 });
const busy = () => problem(503, 'busy');

function after<T>(milliseconds: number, answer: () => T): Promise<T> {
  return new Promise((resolve) => {
    setTimeout(() => {
      resolve(answer());
    }, milliseconds);
  });
}

/** Two tabs of one browser with one cookie, which every answer of the backend sets or deletes. */
async function twoTabs() {
  const { browser, server, now } = setup();
  const hub = new ChannelHub('task');
  const jar: { cookie: string | undefined } = { cookie: undefined };
  const issue = (subject: string) => () => {
    jar.cookie = `cookie of ${subject}`;
    return jsonResponse({
      accessToken: `${subject}-token`,
      expiresAt: now() + LIFETIME_MS,
      subject,
    });
  };
  const deleteCookie = () => {
    jar.cookie = undefined;
    return ended();
  };
  const openTab = (options: { readonly waits?: boolean } = {}): Tab => {
    const tab = browser.tab(options);
    return { ...tab, environment: { ...tab.environment, openChannel: hub.open } };
  };
  const follow = (client: BrowserSessionClient) => {
    const reasons: SessionExpiredReason[] = [];
    client.onSessionExpired(({ reason }) => reasons.push(reason));
    return reasons;
  };
  const signInAs = (subject: string, tab = openTab()) => {
    server.exchange = issue(subject);
    return signIn(tab);
  };
  const first = await signInAs('user-1');
  const reasons = follow(first);
  return {
    browser,
    server,
    now,
    jar,
    issue,
    deleteCookie,
    openTab,
    follow,
    signInAs,
    first,
    reasons,
  };
}

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

describe('BrowserSessionClient sign-in while another tab uses the session', () => {
  it.each<[string, (tabs: Awaited<ReturnType<typeof twoTabs>>) => Promise<unknown>]>([
    [
      'a sign-out',
      ({ server, deleteCookie, first }) => {
        server.logout = () => after(3000, deleteCookie);
        return first.logout();
      },
    ],
    [
      'a refresh',
      ({ server, issue, first }) => {
        server.refresh = () => after(3000, issue('user-1'));
        return first.getAccessToken({ forceRefresh: true });
      },
    ],
  ])('keeps its cookie when the answer to %s is late', async (_name, start) => {
    const tabs = await twoTabs();
    tabs.server.exchange = tabs.issue('user-2');
    const second = await returnFromLogin(tabs.openTab());

    const running = start(tabs);
    await vi.advanceTimersByTimeAsync(1);
    const signingIn = second.handleCallback();
    await vi.advanceTimersByTimeAsync(3000);
    await signingIn;
    await running;
    await vi.advanceTimersByTimeAsync(1);

    expect(tabs.jar.cookie).toBe('cookie of user-2');
    expect(second.account()?.subject).toBe('user-2');
    await expect(second.accessToken()).resolves.toBe('user-2-token');
    await expect(tabs.first.accessToken()).resolves.toBe('user-2-token');
  });

  it('is not signed out by the message about the session before', async () => {
    const { server, deleteCookie, openTab, follow, issue, first } = await twoTabs();
    server.logout = () => after(1000, deleteCookie);
    server.exchange = issue('user-2');
    const second = await returnFromLogin(openTab());
    const reasons = follow(second);

    const logout = first.logout();
    const signingIn = second.handleCallback();
    await vi.advanceTimersByTimeAsync(1000);
    await logout;
    await signingIn;
    await vi.advanceTimersByTimeAsync(1);

    expect(reasons).toEqual([]);
    await expect(second.accessToken()).resolves.toBe('user-2-token');
  });

  it('goes on after 45 seconds when a frozen tab never gives the session back', async () => {
    const { browser, server, issue, openTab } = await twoTabs();
    server.exchange = issue('user-2');
    const second = await returnFromLogin(openTab());
    void browser.locks.request('product:refresh', () => new Promise(() => undefined));

    const signingIn = second.handleCallback();
    await vi.advanceTimersByTimeAsync(TOTAL_MS - 1);
    expect(sessionCalls(server, 'exchange')).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1);

    await expect(signingIn).resolves.toBe(true);
    await expect(second.accessToken()).resolves.toBe('user-2-token');
    expect(sessionCalls(server, 'exchange')).toHaveLength(2);
  });

  it('gives the session back when the exchange gets no answer', async () => {
    const { browser, server, first, openTab } = await twoTabs();
    const second = await returnFromLogin(openTab());
    browser.fetch.mockImplementationOnce(
      (_input, init) =>
        new Promise((_resolve, reject) => {
          init?.signal?.addEventListener('abort', () => {
            reject(new DOMException('aborted', 'AbortError'));
          });
        }),
    );

    const failed = expect(second.handleCallback()).rejects.toMatchObject({
      code: 'token_exchange_failed',
    });
    const refresh = first.getAccessToken({ forceRefresh: true });
    await vi.advanceTimersByTimeAsync(ATTEMPT_MS);

    await failed;
    await refresh;
    expect(sessionCalls(server, 'refresh')).toHaveLength(1);
  });
});

describe('BrowserSessionClient logout of a session that is gone', () => {
  it('sends nothing more after the device slept, for a person who signed in again', async () => {
    const { browser, server, first, signInAs, openTab, jar } = await twoTabs();
    server.logout = busy;
    const logout = first.logout();
    const settled = Promise.allSettled([logout]);
    await vi.advanceTimersByTimeAsync(1);
    expect(sessionCalls(server, 'logout')).toHaveLength(1);

    await signInAs('user-1', openTab({ waits: false }));
    browser.setNow(browser.now() + TEN_MINUTES_MS);
    await vi.advanceTimersByTimeAsync(TOTAL_MS);

    await expect(settled).resolves.toMatchObject([{ reason: { code: 'logout_failed' } }]);
    expect(sessionCalls(server, 'logout')).toHaveLength(1);
    expect(jar.cookie).toBe('cookie of user-1');
    expect(first.account()?.subject).toBe('user-1');
  });

  it('keeps a person who signed in again after another tab signed them out', async () => {
    const { server, first, issue, openTab, deleteCookie, jar } = await twoTabs();
    const waiting = new BrowserSessionClient(CONFIG, openTab().environment);
    server.logout = () => after(1000, deleteCookie);
    server.exchange = issue('user-1');
    const again = await returnFromLogin(openTab());
    const onSignedOut = vi.fn();

    const logout = first.logout();
    const signingIn = again.handleCallback();
    const late = waiting.logout({ onSignedOut });
    await vi.advanceTimersByTimeAsync(5000);
    await Promise.all([logout, signingIn]);

    await expect(late).resolves.toBe(false);
    expect(onSignedOut).not.toHaveBeenCalled();
    expect(sessionCalls(server, 'logout')).toHaveLength(1);
    expect(jar.cookie).toBe('cookie of user-1');
  });

  it('fails when another tab only cleared its state and the backend session goes on', async () => {
    const { server, first, openTab } = await twoTabs();
    server.logout = busy;
    const other = new BrowserSessionClient(CONFIG, openTab().environment);
    const onSignedOut = vi.fn();

    const failed = expect(first.logout({ onSignedOut })).rejects.toMatchObject({
      code: 'logout_failed',
      status: 503,
    });
    other.clearSession();
    await vi.advanceTimersByTimeAsync(TOTAL_MS);

    await failed;
    expect(onSignedOut).not.toHaveBeenCalled();
    server.logout = ended;
    await expect(first.logout({ onSignedOut })).resolves.toBe(false);
    expect(onSignedOut).toHaveBeenCalledOnce();
  });

  it.each<[string, Backend['refresh'], number]>([
    ['the backend refused its refresh', () => problem(401, 'session_expired'), 0],
    ['nothing ended it', busy, 1],
  ])('knows when another tab learned that %s', async (_name, refresh, failures) => {
    const { server, first, openTab } = await twoTabs();
    server.refresh = () => after(1000, refresh).then((answer) => answer);
    server.logout = busy;
    const other = new BrowserSessionClient(CONFIG, openTab().environment);

    const refreshing = Promise.allSettled([other.getAccessToken({ forceRefresh: true })]);
    const settled = Promise.allSettled([first.logout()]);
    await vi.advanceTimersByTimeAsync(TOTAL_MS);
    await refreshing;

    expect((await settled).filter(({ status }) => status === 'rejected')).toHaveLength(failures);
  });
});
