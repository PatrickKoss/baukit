import { describe, expect, it, vi } from 'vitest';

import { BrowserSessionClient, type BrowserSessionClientConfig } from './index.js';
import { jsonResponse, required, type Tab, FAST_POLLING } from './test-support/browser-session.js';
import { CONFIG, sessionCalls, setup, signIn } from './test-support/session-backend.js';

const APP = CONFIG.redirectUri;
const SIGN_OUT_PAGE = 'https://identity.example.test/realm/logout';

const load = (tab: Tab, config: Partial<BrowserSessionClientConfig> = {}) =>
  new BrowserSessionClient({ ...CONFIG, ...config }, tab.environment);

/** A provider with a sign-out page, unlike the one of the other tests. */
function setupWithSignOutPage() {
  const stack = setup();
  const answer = stack.server.fetch;
  stack.server.fetch = async (input, init) => {
    const response = await answer(input, init);
    if (!response.headers.has('content-type')) return response;
    const body: unknown = await response.clone().json();
    return typeof body === 'object' && body !== null && 'issuer' in body
      ? jsonResponse({ ...body, end_session_endpoint: SIGN_OUT_PAGE })
      : response;
  };
  return { ...stack, tab: stack.browser.tab() };
}

const lastAddress = (tab: Tab) => new URL(required(tab.navigations.at(-1)));

/** The provider signed the person out and sends the page back. */
function returnFromSignOut(tab: Tab, state = lastAddress(tab).searchParams.get('state')) {
  tab.setCurrentUrl(state === null ? APP : `${APP}?state=${state}`);
  return load(tab);
}

async function startsLogin(tab: Tab, client: BrowserSessionClient): Promise<URLSearchParams> {
  const before = tab.navigations.length;
  void client.handleCallback();
  await vi.waitFor(() => {
    expect(tab.navigations).toHaveLength(before + 1);
  }, FAST_POLLING);
  return lastAddress(tab).searchParams;
}

describe('signing out at the provider without a session at the backend', () => {
  it('stays on the page unless the app asks for it', async () => {
    const { tab } = setupWithSignOutPage();

    await expect(load(tab).logout()).resolves.toBe(false);

    expect(tab.navigations).toHaveLength(0);
  });

  it('opens the sign-out page of the provider', async () => {
    const { server, tab } = setupWithSignOutPage();

    await expect(load(tab).logout({ endIdpSession: 'always' })).resolves.toBe(true);

    expect(sessionCalls(server, 'logout')).toHaveLength(1);
    const address = lastAddress(tab);
    expect(address.origin + address.pathname).toBe(SIGN_OUT_PAGE);
    expect(Object.fromEntries(address.searchParams)).toEqual({
      client_id: CONFIG.clientId,
      post_logout_redirect_uri: APP,
    });
  });

  it('returns to the address that the app names', async () => {
    const { tab } = setupWithSignOutPage();
    const postLogoutRedirectUri = `${APP}signed-out`;

    await load(tab, { postLogoutRedirectUri }).logout({ endIdpSession: 'always' });

    expect(lastAddress(tab).searchParams.get('post_logout_redirect_uri')).toBe(
      postLogoutRedirectUri,
    );
  });

  it('prefers the address of the backend, which names the session', async () => {
    const { server, tab } = setupWithSignOutPage();
    const client = await signIn(tab);
    const endSessionUrl = `${SIGN_OUT_PAGE}?id_token_hint=x`;
    server.logout = () => jsonResponse({ endSessionUrl });

    await client.logout({ endIdpSession: 'always' });

    expect(tab.navigations.at(-1)).toBe(endSessionUrl);
  });

  it('stays on the page when the provider has no sign-out page', async () => {
    const tab = setup().browser.tab();

    await expect(load(tab).logout({ endIdpSession: 'always' })).resolves.toBe(false);

    expect(tab.navigations).toHaveLength(0);
  });
});

describe('signing out to sign in another way', () => {
  const register = { endIdpSession: 'always', thenLogin: { entry: 'register' } } as const;

  it('opens the registration form when the provider sends the page back', async () => {
    const { tab } = setupWithSignOutPage();
    await load(tab).logout(register);
    expect(lastAddress(tab).pathname).toBe('/realm/logout');
    const client = returnFromSignOut(tab);
    expect(client.hasCallback()).toBe(true);
    expect(client.opensRegistration()).toBe(true);

    const request = await startsLogin(tab, client);

    expect(request.get('prompt')).toBe('create');
    expect(tab.environment.currentUrl()).toBe(APP);
    expect(client.opensRegistration()).toBe(false);
    expect(tab.replacements).toEqual([]);
  });

  it('continues after the sign-out address of the backend too', async () => {
    const { server, tab } = setupWithSignOutPage();
    const client = await signIn(tab);
    server.logout = () => jsonResponse({ endSessionUrl: `${SIGN_OUT_PAGE}?id_token_hint=x` });
    await client.logout(register);
    expect(lastAddress(tab).searchParams.get('id_token_hint')).toBe('x');

    const request = await startsLogin(tab, returnFromSignOut(tab));

    expect(request.get('prompt')).toBe('create');
  });

  it.each([null, 'foreign'])(
    'starts nothing when the page comes back with state %s',
    async (state) => {
      const { tab } = setupWithSignOutPage();
      await load(tab).logout(register);

      await expect(returnFromSignOut(tab, state).handleCallback()).resolves.toBe(false);

      expect(tab.navigations).toHaveLength(1);
    },
  );

  it('starts the sign-in once', async () => {
    const { tab } = setupWithSignOutPage();
    await load(tab).logout(register);
    const state = lastAddress(tab).searchParams.get('state');
    await startsLogin(tab, returnFromSignOut(tab, state));
    tab.sessionStorage.removeItem('product:transaction');

    await expect(returnFromSignOut(tab, state).handleCallback()).resolves.toBe(false);

    expect(tab.navigations).toHaveLength(2);
  });

  it('opens the form at once when the provider has no sign-out page', async () => {
    const tab = setup().browser.tab();

    await expect(load(tab).logout(register)).resolves.toBe(true);

    expect(lastAddress(tab).searchParams.get('prompt')).toBe('create');
  });

  it('opens no form when the backend did not end the session', async () => {
    const { browser, tab } = setupWithSignOutPage();
    const client = await signIn(tab);
    const before = tab.navigations.length;
    browser.fetch.mockRejectedValueOnce(new TypeError('offline'));

    await expect(client.logout(register)).rejects.toMatchObject({ code: 'logout_failed' });

    expect(tab.navigations).toHaveLength(before);
    expect(client.hasSession()).toBe(true);
  });
});
