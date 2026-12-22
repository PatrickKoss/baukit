import { isRecord } from '@baukit/type-guards';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { BrowserSessionClient } from './index.js';
import { problem, type Tab } from './test-support/browser-session.js';
import { CONFIG, returnFromLogin, sessionCalls, signIn } from './test-support/session-backend.js';
import { after, ended, twoTabs } from './test-support/two-tabs.js';

const ERASED = { reason: 'profile_erased', erased: { profileId: 'profile-1' } } as const;
const ACCOUNT_KEY = 'product:account';
const HANDOFF_MS = 2000;
const LOCK_RELEASE_MS = 10;

function gate() {
  let open: () => void = () => undefined;
  const opened = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { opened, open };
}

function isSession(message: unknown): boolean {
  return isRecord(message) && message['type'] === 'session';
}

/** Holds back messages to this tab, as a browser can while the tab gets an answer. */
function slowMessages(tab: Tab, isSlow: (message: unknown) => boolean = () => true) {
  const { opened, open } = gate();
  const { openChannel } = tab.environment;
  if (openChannel === undefined) throw new Error('Expected a tab with a channel.');
  const environment = {
    ...tab.environment,
    openChannel: (name: string) => {
      const channel = openChannel(name);
      return {
        ...channel,
        subscribe: (listener: (message: unknown) => void) => {
          channel.subscribe((message) => {
            if (!isSlow(message)) {
              listener(message);
              return;
            }
            void opened.then(() => {
              listener(message);
            });
          });
        },
      };
    },
  };
  return { tab: { ...tab, environment }, deliver: open };
}

/** `slow` refreshes while `other` clears the session, and gets the message about that late. */
async function refreshingTab() {
  const tabs = await twoTabs();
  const messages = slowMessages(tabs.openTab());
  const slow = new BrowserSessionClient(CONFIG, messages.tab.environment);
  const other = tabs.first;
  const answer = gate();
  tabs.server.refresh = () => answer.opened.then(tabs.issue('user-1'));
  const reasons = tabs.follow(slow);
  const refreshing = slow.getAccessToken({ forceRefresh: true });
  await vi.advanceTimersByTimeAsync(1);
  const answered = async () => {
    answer.open();
    await vi.advanceTimersByTimeAsync(1);
  };
  return { ...tabs, slow, other, answered, deliver: messages.deliver, reasons, refreshing };
}

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

describe('BrowserSessionClient refresh while another tab clears the session', () => {
  it('follows an erasure whose message comes after the answer', async () => {
    const tabs = await refreshingTab();
    tabs.other.clearSession(ERASED);
    await tabs.answered();
    expect(tabs.browser.localStorage.getItem(ACCOUNT_KEY)).toBeNull();
    tabs.deliver();
    await vi.advanceTimersByTimeAsync(1);

    await expect(tabs.refreshing).resolves.toBeUndefined();
    expect(tabs.reasons).toEqual(['profile_erased']);
    expect(tabs.slow.hasSession()).toBe(false);
    expect(tabs.other.hasSession()).toBe(false);
    expect(tabs.browser.localStorage.getItem(ACCOUNT_KEY)).toBeNull();
  });

  it('reports the erasure once when the backend refuses the refresh for it', async () => {
    const tabs = await refreshingTab();
    const refused = gate();
    const late = new BrowserSessionClient(CONFIG, tabs.openTab().environment);
    tabs.server.refresh = () => refused.opened.then(() => problem(401, 'session_expired'));
    await tabs.answered();
    const lateReasons = tabs.follow(late);
    const refreshing = late.getAccessToken({ forceRefresh: true });
    await vi.advanceTimersByTimeAsync(1);

    tabs.other.clearSession(ERASED);
    refused.open();
    await vi.advanceTimersByTimeAsync(1);

    await expect(refreshing).resolves.toBeUndefined();
    expect(lateReasons).toEqual(['profile_erased']);
  });

  it('signs out without a message, and still reports an erasure that comes later', async () => {
    const tabs = await refreshingTab();
    tabs.other.clearSession(ERASED);
    await tabs.answered();
    await vi.advanceTimersByTimeAsync(HANDOFF_MS);

    await expect(tabs.refreshing).resolves.toBeUndefined();
    expect(tabs.reasons).toEqual(['signed_out']);
    expect(tabs.slow.hasSession()).toBe(false);

    tabs.deliver();
    await vi.advanceTimersByTimeAsync(1);
    expect(tabs.reasons).toEqual(['signed_out', 'profile_erased']);
  });

  it('follows an erasure that runs while this tab stores its new session', async () => {
    const tabs = await refreshingTab();
    const { localStorage } = tabs.browser;
    const store = localStorage.setItem.bind(localStorage);
    vi.spyOn(localStorage, 'setItem').mockImplementationOnce((key, value) => {
      tabs.other.clearSession(ERASED);
      store(key, value);
    });
    await tabs.answered();
    tabs.deliver();
    await vi.advanceTimersByTimeAsync(1);

    expect(tabs.reasons).toEqual(['profile_erased']);
    expect(tabs.slow.hasSession()).toBe(false);
    expect(tabs.other.hasSession()).toBe(false);
  });

  it('signs in the account that waited behind the refresh, in every tab', async () => {
    const tabs = await refreshingTab();
    tabs.server.exchange = tabs.issue('user-2');
    const next = await returnFromLogin(tabs.openTab());
    tabs.other.clearSession(ERASED);
    const signingIn = next.handleCallback();
    await tabs.answered();
    tabs.deliver();
    await vi.advanceTimersByTimeAsync(HANDOFF_MS);
    await signingIn;
    await vi.advanceTimersByTimeAsync(1);

    expect(tabs.reasons).toEqual(['profile_erased']);
    expect(tabs.jar.cookie).toBe('cookie of user-2');
    for (const tab of [tabs.slow, tabs.other, next]) {
      await expect(tab.accessToken()).resolves.toBe('user-2-token');
    }
  });
});

describe('BrowserSessionClient messages about an earlier session', () => {
  it('does not take back a session that this tab cleared', async () => {
    const { browser, openTab, first } = await twoTabs();
    const messages = slowMessages(openTab());
    const cleared = new BrowserSessionClient(CONFIG, messages.tab.environment);
    await first.getAccessToken({ forceRefresh: true });

    cleared.clearSession(ERASED);
    messages.deliver();
    await vi.advanceTimersByTimeAsync(1);

    expect(cleared.hasSession()).toBe(false);
    await expect(cleared.accessToken()).resolves.toBeUndefined();
    expect(first.hasSession()).toBe(false);
    expect(browser.localStorage.getItem(ACCOUNT_KEY)).toBeNull();
  });

  it('tells a tab about the erasure of its account after the next sign-in', async () => {
    const { openTab, follow, signInAs, first } = await twoTabs();
    const messages = slowMessages(openTab());
    const slow = new BrowserSessionClient(CONFIG, messages.tab.environment);
    const reasons = follow(slow);

    first.clearSession(ERASED);
    await signInAs('user-2');
    messages.deliver();
    await vi.advanceTimersByTimeAsync(1);

    expect(reasons).toEqual(['profile_erased']);
    await expect(slow.accessToken()).resolves.toBe('user-2-token');
  });

  it('follows the other tabs after the browser cleared the storage', async () => {
    const { browser, signInAs, first, reasons } = await twoTabs();
    await signInAs('user-1');
    await signInAs('user-1');
    await vi.advanceTimersByTimeAsync(1);
    browser.localStorage.clear();

    const next = await signInAs('user-1');
    next.clearSession(ERASED);
    await vi.advanceTimersByTimeAsync(1);

    expect(reasons).toEqual(['profile_erased']);
    expect(first.hasSession()).toBe(false);
  });

  it('keeps a session that began after the clearing of a restarted counter', async () => {
    const { browser, signInAs, first } = await twoTabs();
    await signInAs('user-1');
    await signInAs('user-1');
    await vi.advanceTimersByTimeAsync(1);
    browser.localStorage.clear();
    first.clearSession();

    await signInAs('user-2');
    await vi.advanceTimersByTimeAsync(1);

    await expect(first.accessToken()).resolves.toBe('user-2-token');
  });

  it('does not take back an erased session of a restarted counter', async () => {
    const { browser, openTab, signInAs, first } = await twoTabs();
    await signInAs('user-1');
    const messages = slowMessages(openTab(), isSession);
    const late = new BrowserSessionClient(CONFIG, messages.tab.environment);
    late.clearSession();
    browser.localStorage.clear();

    await signInAs('user-2');
    await vi.advanceTimersByTimeAsync(1);
    first.clearSession(ERASED);
    await vi.advanceTimersByTimeAsync(1);
    messages.deliver();
    await vi.advanceTimersByTimeAsync(1);

    expect(late.hasSession()).toBe(false);
    await expect(late.accessToken()).resolves.toBeUndefined();
  });

  it.each(['-5', '1e999', 'NaN', '2.5', String(Number.MAX_SAFE_INTEGER), '9007199254740993'])(
    'counts again from the start when the stored numbers are %s',
    async (stored) => {
      const { browser, signInAs, openTab } = await twoTabs();
      for (const name of ['generation', 'sign-in', 'ended']) {
        browser.localStorage.setItem(`product:session-${name}`, stored);
      }
      const tab = new BrowserSessionClient(CONFIG, openTab().environment);

      const other = await signInAs('user-2');
      await vi.advanceTimersByTimeAsync(1);
      await expect(tab.accessToken()).resolves.toBe('user-2-token');
      other.clearSession(ERASED);
      await signInAs('user-1');
      await vi.advanceTimersByTimeAsync(1);

      await expect(tab.accessToken()).resolves.toBe('user-1-token');
      await expect(other.accessToken()).resolves.toBe('user-1-token');
      expect(browser.localStorage.getItem('product:session-sign-in')).toBe('2');
    },
  );
});

describe('BrowserSessionClient sign-in that stops', () => {
  it('does not send the code when this tab clears the session during the wait', async () => {
    const { server, first, issue, openTab } = await twoTabs();
    server.refresh = () => after(1000, issue('user-1'));
    const second = await returnFromLogin(openTab());
    const refreshing = first.getAccessToken({ forceRefresh: true });

    const signingIn = second.handleCallback();
    await vi.advanceTimersByTimeAsync(500);
    second.clearSession();
    await vi.advanceTimersByTimeAsync(500);
    await refreshing;

    await expect(signingIn).resolves.toBe(false);
    expect(sessionCalls(server, 'exchange')).toHaveLength(1);
    expect(second.hasSession()).toBe(false);
  });

  /** Web Locks answers in a task of its own after it released the lock. */
  function withLateRelease(tab: Tab): Tab {
    const { locks } = tab.environment;
    if (locks === undefined) throw new Error('Expected a tab with locks.');
    const request = async <T>(name: string, callback: () => Promise<T>): Promise<T> => {
      const value = await locks.request(name, callback);
      return after(LOCK_RELEASE_MS, () => value);
    };
    return { ...tab, environment: { ...tab.environment, locks: { request } } };
  }

  it.each(['this', 'another'] as const)(
    'reports no sign-in when %s tab clears the session before the lock is free',
    async (clearing) => {
      const { first, openTab } = await twoTabs();
      const second = await returnFromLogin(withLateRelease(openTab()));
      const signingIn = second.handleCallback();
      await vi.advanceTimersByTimeAsync(LOCK_RELEASE_MS / 2);
      await expect(second.accessToken()).resolves.toBe('user-1-token');

      (clearing === 'this' ? second : first).clearSession();
      await vi.advanceTimersByTimeAsync(LOCK_RELEASE_MS);

      expect(second.hasSession()).toBe(false);
      await expect(signingIn).resolves.toBe(false);
    },
  );

  /** The page was reloaded: the same tab without the code in its URL. */
  function reload(tab: Tab): BrowserSessionClient {
    tab.setCurrentUrl('https://app.example.test/');
    return new BrowserSessionClient(CONFIG, tab.environment);
  }

  async function reloadedDuringTheWait() {
    const { browser, server, openTab } = await twoTabs();
    void browser.locks.request('product:refresh', () => new Promise(() => undefined));
    const tab = openTab();
    const stopped = await returnFromLogin(tab);
    expect(stopped.hasCallback()).toBe(true);
    void stopped.handleCallback();
    await vi.advanceTimersByTimeAsync(1);
    stopped.dispose();
    return { server, tab };
  }

  it('says so once after a reload during the wait, and keeps the account from before', async () => {
    const { server, tab } = await reloadedDuringTheWait();

    const reloaded = reload(tab);
    expect(reloaded.hasCallback()).toBe(false);
    await expect(reloaded.handleCallback()).rejects.toMatchObject({
      code: 'token_exchange_failed',
    });

    expect(reloaded.account()?.subject).toBe('user-1');
    expect(sessionCalls(server, 'exchange')).toHaveLength(1);
    await expect(reload(tab).handleCallback()).resolves.toBe(false);
  });

  it.each<[string, (client: BrowserSessionClient) => unknown]>([
    ['the next sign-in', (client) => client.login()],
    [
      'the tab cleared the session',
      (client) => {
        client.clearSession();
      },
    ],
  ])('says nothing after %s', async (_name, act) => {
    const { tab } = await reloadedDuringTheWait();
    const acting = reload(tab);
    await act(acting);

    await expect(reload(tab).handleCallback()).resolves.toBe(false);
  });

  it('says nothing after a reload once the sign-in is done', async () => {
    const { openTab } = await twoTabs();
    const tab = openTab();
    await signIn(tab);

    await expect(reload(tab).handleCallback()).resolves.toBe(false);
  });
});

describe('BrowserSessionClient logout from onSignedOut', () => {
  it('signs out the person who signed in again in another tab meanwhile', async () => {
    const { server, first, signInAs, deleteCookie, jar } = await twoTabs();
    server.logout = deleteCookie;
    const closing = gate();
    const logout = first.logout({ onSignedOut: () => closing.opened });
    await vi.advanceTimersByTimeAsync(1);
    const again = await signInAs('user-1');
    await vi.advanceTimersByTimeAsync(1);

    await expect(first.logout()).resolves.toBe(false);
    await vi.advanceTimersByTimeAsync(1);

    expect(sessionCalls(server, 'logout')).toHaveLength(2);
    expect(again.hasSession()).toBe(false);
    expect(jar.cookie).toBeUndefined();
    closing.open();
    await logout;
  });

  it('does not wait for itself', async () => {
    const { server, first } = await twoTabs();
    server.logout = ended;
    const nested: boolean[] = [];

    const logout = first.logout({
      onSignedOut: async () => {
        nested.push(await first.logout());
      },
    });

    await expect(logout).resolves.toBe(false);
    expect(nested).toEqual([false]);
    expect(sessionCalls(server, 'logout')).toHaveLength(1);
  });
});
