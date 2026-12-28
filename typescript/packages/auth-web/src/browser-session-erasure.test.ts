import { afterEach, beforeEach, describe, expect, expectTypeOf, it, vi } from 'vitest';

import { BrowserSessionClient, type ErasedProfile, type SessionExpiredEvent } from './index.js';
import { problem, type Browser } from './test-support/browser-session.js';
import {
  CONFIG,
  returnFromLogin,
  sessionCalls,
  setup,
  signIn,
} from './test-support/session-backend.js';
import { ended, twoTabs as tabsWithCookie } from './test-support/two-tabs.js';

const ACCOUNT = {
  issuer: 'https://issuer.example.test',
  subject: 'account-a',
  tokenIssuedAt: 100,
  tokenId: 'token',
};

async function twoTabs() {
  const { browser, server } = setup();
  const other = new BrowserSessionClient(CONFIG, browser.tab().environment);
  const client = await signIn(browser.tab());
  await Promise.resolve();
  const events: SessionExpiredEvent[] = [];
  other.onSessionExpired((event) => events.push(event));
  return { browser, server, client, other, events };
}

function send(browser: Browser, message: object): Promise<void> {
  browser.hub.open('product:session').postMessage(message);
  return Promise.resolve();
}

describe('an erasure that ends the session of other tabs', () => {
  it.each<ErasedProfile>([
    { profileId: 'profile-a', account: ACCOUNT },
    { profileId: 'profile-a', account: { ...ACCOUNT, sessionId: 'session' } },
    { profileId: 'profile-a' },
    { account: ACCOUNT },
  ])('names the erased profile in every tab: %j', async (erased) => {
    const { client, other, events } = await twoTabs();
    const ownEvents = vi.fn();
    client.onSessionExpired(ownEvents);

    client.clearSession({ reason: 'profile_erased', erased });
    await Promise.resolve();

    const event = { type: 'session-expired', reason: 'profile_erased', erased };
    expect(ownEvents).toHaveBeenCalledExactlyOnceWith(event);
    expect(events).toEqual([event]);
    expect(other.hasSession()).toBe(false);
  });

  it('is a sign-out in other tabs when the refused request knew nobody', async () => {
    const { client, events } = await twoTabs();

    client.clearSession({ reason: 'profile_erased', erased: {} });
    await Promise.resolve();

    expect(events).toEqual([{ type: 'session-expired', reason: 'signed_out' }]);
  });

  it('is a sign-out in other tabs when a caller without types leaves out the name', async () => {
    const { client, events } = await twoTabs();

    const options = { reason: 'profile_erased' as const };
    expectTypeOf(options).not.toExtend<Parameters<typeof client.clearSession>[0]>();
    const untyped: { clearSession(options: object): void } = client;
    untyped.clearSession(options);
    await Promise.resolve();

    expect(client.hasSession()).toBe(false);
    expect(events).toEqual([{ type: 'session-expired', reason: 'signed_out' }]);
  });

  it('is a sign-out for a tab of an older version', async () => {
    const { browser, client } = await twoTabs();

    client.clearSession({ reason: 'profile_erased', erased: { account: ACCOUNT } });

    expect(browser.hub.posted.at(-1)).toMatchObject({ type: 'signed-out', cause: 'cleared' });
  });

  it('is a sign-out when a tab of an older version reports it and the backend refuses', async () => {
    const { browser, events, server } = await twoTabs();
    server.refresh = () => problem(401, 'session_expired');

    await send(browser, { type: 'signed-out', cause: 'profile_erased' });

    await expect.poll(() => events).toEqual([{ type: 'session-expired', reason: 'signed_out' }]);
  });

  it.each([
    'text',
    { profileId: 7 },
    { account: { ...ACCOUNT, issuer: '' } },
    { account: { ...ACCOUNT, tokenIssuedAt: '100' } },
    { account: { ...ACCOUNT, tokenId: undefined } },
  ])('ignores a malformed name: %j', async (erased) => {
    const { browser, events } = await twoTabs();

    await send(browser, { type: 'signed-out', cause: 'cleared', erased, generation: 1 });

    expect(events).toEqual([{ type: 'session-expired', reason: 'signed_out' }]);
  });
});

describe('an erasure of an earlier account that arrives after the next sign-in', () => {
  const ERASED = { profileId: 'profile-a', account: ACCOUNT };

  async function nextAccount() {
    const tabs = await tabsWithCookie();
    const next = await tabs.signInAs('user-2');
    const reasons = tabs.follow(next);
    const erasures: ErasedProfile[] = [];
    next.onOtherProfileErased((erased) => erasures.push(erased));
    const sendLate = async (message: object) => {
      const { environment } = tabs.openTab();
      environment.openChannel?.('product:session').postMessage(message);
      await new Promise((resolve) => {
        setTimeout(resolve, 0);
      });
    };
    return { next, reasons, erasures, sendLate };
  }

  it('is told without ending the session', async () => {
    const { next, reasons, erasures, sendLate } = await nextAccount();

    await sendLate({ type: 'signed-out', cause: 'cleared', erased: ERASED, generation: 1 });

    expect(erasures).toEqual([ERASED]);
    expect(reasons).toEqual([]);
    expect(next.account()?.subject).toBe('user-2');
    await expect(next.getAccessToken()).resolves.toBe('user-2-token');
  });

  it('is not told for a plain sign-out', async () => {
    const { reasons, erasures, sendLate } = await nextAccount();

    await sendLate({ type: 'signed-out', cause: 'signed_out', generation: 1 });

    expect(erasures).toEqual([]);
    expect(reasons).toEqual([]);
  });

  it('is not told twice when it ends the session', async () => {
    const { next, reasons, erasures, sendLate } = await nextAccount();

    await sendLate({ type: 'signed-out', cause: 'cleared', erased: ERASED, generation: 2 });

    expect(reasons).toEqual(['profile_erased']);
    expect(erasures).toEqual([]);
    await expect(next.getAccessToken()).resolves.toBeUndefined();
  });

  it('stops telling a listener that left', async () => {
    const { next, sendLate } = await nextAccount();
    const listener = vi.fn();
    next.onOtherProfileErased(listener)();

    await sendLate({ type: 'signed-out', cause: 'cleared', erased: ERASED, generation: 1 });

    expect(listener).not.toHaveBeenCalled();
  });
});

describe('the session cookie of an erased account', () => {
  const ERASED = { reason: 'profile_erased', erased: { profileId: 'profile-a' } } as const;
  const LONGEST_REMOVAL_MS = 45_000;

  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  async function signedIn() {
    const tabs = await tabsWithCookie();
    tabs.server.logout = tabs.deleteCookie;
    return tabs;
  }

  const settle = () => vi.advanceTimersByTimeAsync(LONGEST_REMOVAL_MS);

  it('is deleted, while this device is signed out at once', async () => {
    const { first, jar } = await signedIn();

    first.clearSession(ERASED);
    expect(first.hasSession()).toBe(false);
    await settle();

    expect(jar.cookie).toBeUndefined();
  });

  it('stays after a plain clearing', async () => {
    const { first, jar } = await signedIn();

    first.clearSession();
    await settle();

    expect(jar.cookie).toBe('cookie of user-1');
  });

  it('is deleted by a backend that was busy at first', async () => {
    const { first, jar, server, deleteCookie } = await signedIn();
    const answers = [() => problem(503, 'busy'), deleteCookie];
    server.logout = () => (answers.shift() ?? ended)();

    first.clearSession(ERASED);
    await settle();

    expect(jar.cookie).toBeUndefined();
  });

  it.each<[string, () => Response | Promise<Response>]>([
    ['cannot be reached', () => Promise.reject(new TypeError('offline'))],
    ['refuses', () => problem(403, 'csrf_rejected')],
    ['never answers', () => new Promise<never>(() => undefined)],
  ])('changes nothing for the person when the backend %s', async (_name, logout) => {
    const { first, reasons, server } = await signedIn();
    server.logout = logout;

    first.clearSession(ERASED);
    await settle();

    expect(sessionCalls(server, 'logout')).toHaveLength(1);
    expect(reasons).toEqual(['profile_erased']);
    expect(first.hasSession()).toBe(false);
  });

  it('is deleted after a running refresh set it again', async () => {
    const { first, jar, server, issue } = await signedIn();
    server.refresh = () =>
      new Promise((resolve) => {
        setTimeout(() => {
          resolve(issue('user-1')());
        }, 1000);
      });
    const refresh = first.getAccessToken({ forceRefresh: true });
    await vi.advanceTimersByTimeAsync(0);

    first.clearSession(ERASED);
    await settle();

    await expect(refresh).resolves.toBeUndefined();
    expect(jar.cookie).toBeUndefined();
  });

  it('stays when it belongs to a sign-in that this tab does not know yet', async () => {
    const { first, jar, signInAs } = await signedIn();
    const other = signInAs('user-2').then(() => {
      first.clearSession(ERASED);
    });
    await settle();
    await other;

    expect(jar.cookie).toBe('cookie of user-2');
  });

  it('stays when somebody signs in before the backend is asked', async () => {
    const { browser, first, jar, server, issue, openTab } = await signedIn();
    const other = await returnFromLogin(openTab());
    server.exchange = issue('user-2');
    void browser.locks.request(
      'product:refresh',
      () =>
        new Promise((resolve) => {
          setTimeout(resolve, 1000);
        }),
    );
    const signedInAgain = other.handleCallback();

    first.clearSession(ERASED);
    await settle();

    await expect(signedInAgain).resolves.toBe(true);
    expect(other.hasSession()).toBe(true);
    expect(jar.cookie).toBe('cookie of user-2');
  });
});
