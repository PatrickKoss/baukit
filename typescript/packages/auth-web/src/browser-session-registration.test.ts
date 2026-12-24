import { afterEach, describe, expect, it, vi } from 'vitest';

import { appearanceStateDecoration, BrowserSessionClient } from './index.js';
import { required, type Tab, FAST_POLLING } from './test-support/browser-session.js';
import { CONFIG, sessionCalls, setup, signIn } from './test-support/session-backend.js';

const REGISTER = {
  entry: 'register',
  stateDecoration: appearanceStateDecoration({ mode: 'dark' }),
} as const;

const load = (tab: Tab) => new BrowserSessionClient(CONFIG, tab.environment);

function request(tab: Tab): URLSearchParams {
  return new URL(required(tab.navigations.at(-1))).searchParams;
}

/** The provider answers the last request of the tab, and the app loads again. */
function answer(tab: Tab, parameters: Record<string, string>): BrowserSessionClient {
  const state = required(request(tab).get('state'));
  const query = new URLSearchParams({ state, ...parameters }).toString();
  tab.setCurrentUrl(`${CONFIG.redirectUri}?${query}`);
  return load(tab);
}

async function askedTab() {
  const { server, browser } = setup();
  const tab = browser.tab();
  await load(tab).login(REGISTER);
  return { server, tab };
}

async function openedForm(tab: Tab): Promise<void> {
  void answer(tab, { error: 'login_required' }).handleCallback();
  await vi.waitFor(() => {
    expect(request(tab).get('prompt')).toBe('create');
  }, FAST_POLLING);
}

afterEach(() => {
  vi.useRealTimers();
});

describe('a registration', () => {
  it('first asks without a page whether the browser is signed in at the provider', async () => {
    const { tab } = await askedTab();

    expect(request(tab).get('prompt')).toBe('none');
    expect(request(tab).has('max_age')).toBe(false);
  });

  it('opens the form when it is not, and signs the new account in', async () => {
    const { server, tab } = await askedTab();
    const askedState = request(tab).get('state');

    await openedForm(tab);

    expect(request(tab).get('state')).toMatch(/^ap1\.d\.[0-9a-f]{64}$/u);
    expect(request(tab).get('state')).not.toBe(askedState);
    expect(tab.navigations).toHaveLength(2);
    expect(tab.replacements).toEqual([tab.navigations[1]]);
    await expect(answer(tab, { code: 'c' }).handleCallback()).resolves.toBe(true);
    expect(sessionCalls(server, 'exchange')).toHaveLength(1);
  });

  it.each([
    { code: 'c' },
    { error: 'interaction_required' },
    { error: 'consent_required' },
    { error: 'account_selection_required' },
  ])('reports the signed-in person and does not sign them in, for %o', async (parameters) => {
    const { server, tab } = await askedTab();
    const client = answer(tab, parameters);

    await expect(client.handleCallback()).rejects.toMatchObject({
      code: 'authorization_failed',
      reason: 'already_signed_in',
    });

    expect(client.hasSession()).toBe(false);
    expect(sessionCalls(server, 'exchange')).toHaveLength(0);
    expect(tab.navigations).toHaveLength(1);
  });

  it.each([
    [{ error: 'access_denied' }, 'access_denied'],
    [{ error: 'temporarily_unavailable' }, 'other'],
    [{ error: 'temporarily_unavailable', error_description: 'authentication_expired' }, 'other'],
    [{ error: 'server_error' }, 'other'],
  ])('starts nothing after another refusal, for %o', async (parameters, reason) => {
    const { tab } = await askedTab();
    const client = answer(tab, parameters);

    expect(client.opensRegistration()).toBe(false);
    await expect(client.handleCallback()).rejects.toMatchObject({
      code: 'authorization_failed',
      reason,
    });

    expect(tab.navigations).toHaveLength(1);
  });

  it('tells that it opens the form until the answer is taken', async () => {
    const { tab } = await askedTab();
    expect(load(tab).opensRegistration()).toBe(false);
    const client = answer(tab, { error: 'login_required' });

    expect(client.hasCallback()).toBe(true);
    expect(client.opensRegistration()).toBe(true);
    void client.handleCallback();

    expect(client.opensRegistration()).toBe(false);
  });

  it('does not tell so for the answer of a sign-in or a foreign link', async () => {
    const tab = setup().browser.tab();
    tab.setCurrentUrl(`${CONFIG.redirectUri}?error=login_required&state=foreign`);
    expect(load(tab).opensRegistration()).toBe(false);

    await load(tab).login();
    expect(answer(tab, { error: 'login_required' }).opensRegistration()).toBe(false);

    await load(tab).login(REGISTER);
    tab.setCurrentUrl(`${CONFIG.redirectUri}?error=login_required&state=foreign`);
    expect(load(tab).opensRegistration()).toBe(false);
  });

  it('starts nothing on a reload before the form is there', async () => {
    const { tab } = await askedTab();
    await openedForm(tab);
    const reloaded = load(tab);

    expect(reloaded.hasCallback()).toBe(false);
    await expect(reloaded.handleCallback()).resolves.toBe(false);
    expect(tab.navigations).toHaveLength(2);
  });

  it('settles when the browser does not leave for the form', async () => {
    const { tab } = await askedTab();
    vi.useFakeTimers();
    const callback = answer(tab, { error: 'login_required' }).handleCallback();
    await vi.waitFor(() => {
      expect(tab.navigations).toHaveLength(2);
    });
    await vi.advanceTimersByTimeAsync(20_000);

    await expect(callback).resolves.toBe(false);
    expect(tab.navigations).toHaveLength(2);
  });

  it.each([
    ['cannot be reached', () => Promise.reject(new TypeError('network'))],
    [
      'does not answer',
      (init: RequestInit | undefined) =>
        new Promise<Response>((_resolve, reject) => {
          init?.signal?.addEventListener('abort', () => {
            reject(new DOMException('aborted', 'AbortError'));
          });
        }),
    ],
  ])('reports a provider that %s before the form opens', async (_name, respond) => {
    const { server, tab } = await askedTab();
    server.fetch = (_input, init) => respond(init);
    vi.useFakeTimers();
    const callback = expect(
      answer(tab, { error: 'login_required' }).handleCallback(),
    ).rejects.toMatchObject({ code: 'discovery_failed' });
    await vi.advanceTimersByTimeAsync(20_000);

    await callback;
    expect(tab.navigations).toHaveLength(1);
  });

  it('follows the last of two clicks', async () => {
    const tab = setup().browser.tab();
    const client = load(tab);
    await Promise.all([client.login(REGISTER), client.login(REGISTER)]);

    await openedForm(tab);

    expect(tab.navigations).toHaveLength(3);
  });

  it('asks again on the next try', async () => {
    const { tab } = await askedTab();
    const client = answer(tab, { code: 'c' });
    await expect(client.handleCallback()).rejects.toMatchObject({ reason: 'already_signed_in' });

    await client.login(REGISTER);

    expect(request(tab).get('prompt')).toBe('none');
  });

  it('asks when the app signed out but the provider keeps its session', async () => {
    const tab = setup().browser.tab();
    const client = await signIn(tab);

    await client.logout({ endIdpSession: false, thenLogin: REGISTER });

    expect(request(tab).get('prompt')).toBe('none');
  });
});
