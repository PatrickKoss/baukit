// @vitest-environment jsdom
import { BrowserSessionClient, type ErasedProfile } from '@baukit/auth-web';
import { beforeEach, expect, it } from 'vitest';

import { otherErasures } from '../erased-profiles';
import { appearance, DEFAULT_APPEARANCE } from '../settings/appearance';
import { createSignInPort } from './provider-client';

const ISSUER = 'https://login.example.test/realms/product';
const APP = 'https://app.example.test/';

const DISCOVERY = {
  issuer: ISSUER,
  authorization_endpoint: `${ISSUER}/auth`,
  token_endpoint: `${ISSUER}/token`,
  end_session_endpoint: `${ISSUER}/logout`,
};

/** The tab of a person whom only the provider knows: the backend has no session. */
function openTab() {
  let address = APP;
  const port = createSignInPort(
    'test provider',
    () =>
      new BrowserSessionClient(
        {
          apiBaseUrl: 'https://api.example.test',
          issuer: ISSUER,
          clientId: 'product-web',
          redirectUri: APP,
        },
        {
          fetch: (input) =>
            Promise.resolve(
              new Request(input).url.startsWith(ISSUER)
                ? Response.json(DISCOVERY)
                : new Response(null, { status: 204 }),
            ),
          crypto: globalThis.crypto,
          localStorage,
          sessionStorage,
          currentUrl: () => address,
          navigate: (url) => {
            address = url;
          },
          replaceUrl: (url) => {
            address = url;
          },
          now: () => Date.now(),
        },
      ),
  );
  return {
    port,
    address: () => new URL(address),
    returnTo: (url: string) => {
      address = url;
    },
  };
}

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  appearance.set({ ...DEFAULT_APPEARANCE, mode: 'dark' });
});

it('opens the registration form in the mode of the app, for a person the provider does not know', async () => {
  const before = openTab();
  await before.port.signIn({ entry: 'register' });
  const question = before.address().searchParams;
  expect(question.get('prompt')).toBe('none');
  expect(question.get('state')).toMatch(/^ap1\.d\./u);

  const after = openTab();
  after.returnTo(`${APP}?error=login_required&state=${question.get('state') ?? ''}`);
  expect(after.port.opensRegistration()).toBe(true);
  void after.port.handleCallback();

  await expect.poll(() => after.address().searchParams.get('prompt')).toBe('create');
  expect(after.address().searchParams.get('state')).toMatch(/^ap1\.d\./u);
  expect(after.port.opensRegistration()).toBe(false);
});

it('signs nobody in and opens no form for a person the provider knows', async () => {
  const before = openTab();
  await before.port.signIn({ entry: 'register' });
  const state = before.address().searchParams.get('state') ?? '';

  const after = openTab();
  after.returnTo(`${APP}?code=one-time&state=${state}`);
  expect(after.port.opensRegistration()).toBe(false);
  await expect(after.port.handleCallback()).rejects.toMatchObject({ reason: 'already_signed_in' });

  expect(after.address().href).toBe(APP);
  expect(after.port.hasSession()).toBe(false);
});

it('ends the session of the provider before it opens the registration form', async () => {
  const before = openTab();
  await before.port.signOut({ endIdpSession: 'always', thenLogin: { entry: 'register' } });
  const signOut = before.address();
  expect(signOut.href).toContain(`${ISSUER}/logout?`);
  expect(signOut.searchParams.get('client_id')).toBe('product-web');
  expect(signOut.searchParams.get('post_logout_redirect_uri')).toBe(APP);

  const after = openTab();
  after.returnTo(`${APP}?state=${signOut.searchParams.get('state') ?? ''}`);
  expect(after.port.hasCallback()).toBe(true);
  expect(after.port.opensRegistration()).toBe(true);
  void after.port.handleCallback();

  await expect.poll(() => after.address().searchParams.get('prompt')).toBe('create');
  expect(after.address().searchParams.get('state')).toMatch(/^ap1\.d\./u);
});

it('reports a profile that another tab erased before this sign-in', async () => {
  const erased = { profileId: 'profile-a' };
  const tab: { tell?: (erased: ErasedProfile) => void } = {};
  const port = createSignInPort('test provider', () => ({
    hasSession: () => false,
    login: () => Promise.resolve(),
    handleCallback: () => Promise.resolve(false),
    accessToken: () => Promise.resolve(undefined),
    subscribeSessionExpired: () => () => undefined,
    onOtherProfileErased: (listener) => {
      tab.tell = listener;
      return () => undefined;
    },
    logout: () => Promise.resolve(true),
    clearSession: () => undefined,
  }));
  await port.handleCallback();
  const reports: ErasedProfile[] = [];
  const stop = otherErasures.subscribe((report) => reports.push(report));

  tab.tell?.(erased);

  expect(reports).toEqual([erased]);
  stop();
});
