import { describe, expect, it, vi } from 'vitest';

import { appearanceStateDecoration, BrowserSessionClient } from './index.js';
import { required, type Tab } from './test-support/browser-session.js';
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
  });
}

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

  it('starts nothing after another refusal', async () => {
    const { tab } = await askedTab();

    await expect(answer(tab, { error: 'access_denied' }).handleCallback()).rejects.toMatchObject({
      reason: 'access_denied',
    });

    expect(tab.navigations).toHaveLength(1);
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
