// @vitest-environment jsdom
import { BrowserSessionClient } from '@baukit/auth-web';
import { beforeEach, expect, it } from 'vitest';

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

it('opens the registration form of the provider in the mode of the app', async () => {
  const { port, address } = openTab();
  await port.signIn({ entry: 'register' });

  expect(address().searchParams.get('prompt')).toBe('create');
  expect(address().searchParams.get('state')).toMatch(/^ap1\.d\./u);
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
  void after.port.handleCallback();

  await expect.poll(() => after.address().searchParams.get('prompt')).toBe('create');
  expect(after.address().searchParams.get('state')).toMatch(/^ap1\.d\./u);
});
