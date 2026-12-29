import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { appearanceStateDecoration, BrowserSessionClient, type LoginOptions } from './index.js';
import { required, type Browser, type Tab, FAST_POLLING } from './test-support/browser-session.js';
import {
  CONFIG,
  returnFromLogin,
  sessionCalls,
  setup,
  signIn,
} from './test-support/session-backend.js';

const APP = CONFIG.redirectUri;
const SIGNED_IN_ELSEWHERE = {
  error: 'temporarily_unavailable',
  error_description: 'authentication_expired',
};
const LONGEST_LEAVE_MS = 10_000;

const load = (tab: Tab) => new BrowserSessionClient(CONFIG, tab.environment);

function request(tab: Tab): URLSearchParams {
  return new URL(required(tab.navigations.at(-1))).searchParams;
}

/** The provider answers the last request of the tab, and the app loads again. */
function answer(tab: Tab, parameters: Record<string, string>): BrowserSessionClient {
  const state = required(request(tab).get('state'));
  tab.setCurrentUrl(`${APP}?${new URLSearchParams({ state, ...parameters }).toString()}`);
  return load(tab);
}

/** Resolves when the page left for another sign-in, and rejects like the callback. */
async function restarted(tab: Tab, client: BrowserSessionClient): Promise<void> {
  const before = tab.navigations.length;
  const callback = client.handleCallback();
  await Promise.race([
    callback,
    vi.waitFor(() => {
      expect(tab.navigations).toHaveLength(before + 1);
    }, FAST_POLLING),
  ]);
  expect(tab.navigations).toHaveLength(before + 1);
}

function passTime(browser: Browser, seconds: number): void {
  browser.setNow(browser.now() + seconds * 1000);
}

async function waitingTab(options: LoginOptions = {}) {
  const { browser, server } = setup();
  const tab = browser.tab();
  await load(tab).login(options);
  return { browser, server, tab };
}

describe('the tab that waited while another tab finished the sign-in', () => {
  it('starts the sign-in again with the state decoration and signs in', async () => {
    const { server, tab } = await waitingTab({
      stateDecoration: appearanceStateDecoration({ mode: 'dark' }),
    });
    const firstState = request(tab).get('state');

    await restarted(tab, answer(tab, SIGNED_IN_ELSEWHERE));

    expect(request(tab).get('state')).toMatch(/^ap1\.d\.[0-9a-f]{64}$/u);
    expect(request(tab).get('state')).not.toBe(firstState);
    expect(request(tab).has('prompt')).toBe(false);
    expect(request(tab).has('max_age')).toBe(false);
    await expect(answer(tab, { code: 'c' }).handleCallback()).resolves.toBe(true);
    expect(sessionCalls(server, 'exchange')).toHaveLength(1);
  });

  it('starts it again once and then reports the reason', async () => {
    const { tab } = await waitingTab();
    await restarted(tab, answer(tab, SIGNED_IN_ELSEWHERE));

    await expect(answer(tab, SIGNED_IN_ELSEWHERE).handleCallback()).rejects.toMatchObject({
      code: 'authorization_failed',
      reason: 'already_signed_in',
    });
  });

  it('may start again after a sign-in that succeeded', async () => {
    const { tab } = await waitingTab();
    await restarted(tab, answer(tab, SIGNED_IN_ELSEWHERE));
    const client = answer(tab, { code: 'c' });
    await client.handleCallback();
    await client.login();

    await restarted(tab, answer(tab, SIGNED_IN_ELSEWHERE));
  });

  it('may start again after a sign-out', async () => {
    const { tab } = await waitingTab();
    await restarted(tab, answer(tab, SIGNED_IN_ELSEWHERE));
    const client = answer(tab, SIGNED_IN_ELSEWHERE);
    await expect(client.handleCallback()).rejects.toMatchObject({ reason: 'already_signed_in' });
    await client.logout();
    await client.login();

    await restarted(tab, answer(tab, SIGNED_IN_ELSEWHERE));
  });

  it('asks for a newer authentication, not for the password, after a sign-out', async () => {
    const { browser } = setup();
    const tab = browser.tab();
    const client = await signIn(tab);
    await client.logout();
    await client.login();
    expect(request(tab).get('prompt')).toBe('login');
    passTime(browser, 90.2);

    await restarted(tab, answer(tab, SIGNED_IN_ELSEWHERE));

    expect(request(tab).has('prompt')).toBe(false);
    expect(request(tab).get('max_age')).toBe('91');
  });

  it('asks for a newer authentication when the first request had to be a fresh sign-in', async () => {
    const { browser, tab } = await waitingTab({ freshLogin: true });
    expect(request(tab).get('prompt')).toBe('login');
    passTime(browser, 90.2);

    await restarted(tab, answer(tab, SIGNED_IN_ELSEWHERE));

    expect(request(tab).get('max_age')).toBe('91');
  });

  it('asks for the password when the clock went back meanwhile', async () => {
    const { browser } = setup();
    const tab = browser.tab();
    const client = await signIn(tab);
    await client.logout();
    await client.login();
    passTime(browser, -60);

    await restarted(tab, answer(tab, SIGNED_IN_ELSEWHERE));

    expect(request(tab).get('prompt')).toBe('login');
  });

  it('signs a new account in without a page of the provider', async () => {
    const { browser, tab } = await waitingTab({ entry: 'register' });
    await restarted(tab, answer(tab, { error: 'login_required' }));
    passTime(browser, 40);

    await restarted(tab, answer(tab, SIGNED_IN_ELSEWHERE));

    expect(request(tab).get('prompt')).toBe('none');
    expect(request(tab).get('max_age')).toBe('40');
    await expect(answer(tab, { code: 'c' }).handleCallback()).resolves.toBe(true);
  });

  it.each(['login_required', 'interaction_required'])(
    'reports an account from before the registration, which answers %s',
    async (error) => {
      const { tab } = await waitingTab({ entry: 'register' });
      await restarted(tab, answer(tab, { error: 'login_required' }));
      await restarted(tab, answer(tab, SIGNED_IN_ELSEWHERE));

      await expect(answer(tab, { error }).handleCallback()).rejects.toMatchObject({
        code: 'authorization_failed',
        reason: 'already_signed_in',
      });
    },
  );

  it.each([
    { error: 'temporarily_unavailable' },
    { error: 'temporarily_unavailable', error_description: 'maintenance' },
    { error: 'access_denied' },
    { error: 'login_required' },
  ])('starts nothing again after %o', async (refusal) => {
    const { tab } = await waitingTab();

    await expect(answer(tab, refusal).handleCallback()).rejects.toMatchObject({
      code: 'authorization_failed',
    });
    expect(tab.navigations).toHaveLength(1);
  });

  it('starts nothing for another state', async () => {
    const { tab } = await waitingTab();
    const client = answer(tab, { ...SIGNED_IN_ELSEWHERE, state: 'foreign' });

    await expect(client.handleCallback()).rejects.toMatchObject({
      code: 'callback_state_mismatch',
    });
    expect(tab.navigations).toHaveLength(1);
  });

  describe('when the person comes back before the page is gone', () => {
    beforeEach(() => {
      vi.useFakeTimers();
    });
    afterEach(() => {
      vi.useRealTimers();
    });

    it('stops waiting', async () => {
      const { tab } = await waitingTab();
      const callback = answer(tab, SIGNED_IN_ELSEWHERE).handleCallback();
      await vi.waitFor(() => {
        expect(tab.navigations).toHaveLength(2);
      });

      await vi.advanceTimersByTimeAsync(LONGEST_LEAVE_MS);

      await expect(callback).resolves.toBe(false);
    });
  });
});

describe('a tab that gets an answer to no sign-in of its own', () => {
  it.each([
    { code: 'c', state: 's' },
    { code: 'c' },
    { ...SIGNED_IN_ELSEWHERE, state: 's' },
    { error: 'access_denied', state: 's' },
  ])('signs nobody in and starts nothing for %o', async (parameters) => {
    const { browser, server } = setup();
    const tab = browser.tab();
    tab.setCurrentUrl(`${APP}?${new URLSearchParams(parameters).toString()}`);
    const client = load(tab);

    await expect(client.handleCallback()).resolves.toBe(false);

    expect(client.hasSession()).toBe(false);
    expect(tab.environment.currentUrl()).toBe(APP);
    expect(tab.navigations).toHaveLength(0);
    expect(server.calls).toHaveLength(0);
  });

  it('goes on with the session of the browser', async () => {
    const { browser, server } = setup();
    await signIn(browser.tab());
    const mailTab = browser.tab();
    mailTab.setCurrentUrl(`${APP}?code=c&state=s`);
    const client = load(mailTab);

    await expect(client.handleCallback()).resolves.toBe(false);
    await expect(client.restore()).resolves.toBe(true);

    expect(sessionCalls(server, 'exchange')).toHaveLength(1);
  });

  it('needs no second password after a sign-out, also after a reload', async () => {
    const { browser } = setup();
    const client = await signIn(browser.tab());
    await client.logout();
    passTime(browser, 120);
    const mailTab = browser.tab();
    mailTab.setCurrentUrl(`${APP}?code=c&state=s`);
    await load(mailTab).handleCallback();

    await load(mailTab).login();

    expect(request(mailTab).has('prompt')).toBe(false);
    expect(request(mailTab).get('max_age')).toBe('120');
  });

  it('asks for the password again after the next sign-out', async () => {
    const { browser } = setup();
    const mailTab = browser.tab();
    mailTab.setCurrentUrl(`${APP}?code=c&state=s`);
    await load(mailTab).handleCallback();
    const client = await signIn(mailTab);
    await client.logout();

    await client.login();

    expect(request(mailTab).get('prompt')).toBe('login');
  });

  it('asks for the password when the time of the sign-out is unknown', async () => {
    const { browser } = setup();
    browser.localStorage.setItem('product:force-login', '1');
    const mailTab = browser.tab();
    mailTab.setCurrentUrl(`${APP}?code=c&state=s`);
    const client = load(mailTab);
    await client.handleCallback();

    await client.login();

    expect(request(mailTab).get('prompt')).toBe('login');
  });
});

it('signs both tabs in when they return at the same moment', async () => {
  const { browser, server } = setup();
  const [waiting, mail] = [browser.tab(), browser.tab()];
  await load(waiting).login();
  await restarted(waiting, answer(waiting, SIGNED_IN_ELSEWHERE));
  const first = answer(waiting, { code: 'one' });
  const second = await returnFromLogin(mail);

  await expect(Promise.all([first.handleCallback(), second.handleCallback()])).resolves.toEqual([
    true,
    true,
  ]);

  expect(sessionCalls(server, 'exchange')).toHaveLength(2);
  await expect(first.getAccessToken()).resolves.toBeDefined();
  await expect(second.getAccessToken()).resolves.toBeDefined();
});
