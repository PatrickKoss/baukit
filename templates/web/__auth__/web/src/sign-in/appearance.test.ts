// @vitest-environment jsdom
import { BrowserSessionClient } from '@baukit/auth-web';
import type { ColorMode } from '@baukit/preferences-core';
import { afterEach, expect, it, vi } from 'vitest';

import { appearance, DEFAULT_APPEARANCE } from '../settings/appearance';
import { createSignInPort } from './provider-client';

const ISSUER = 'https://login.example.test/realms/product';

/** The `state` that the provider, and so the theme of its sign-in page, receives. */
async function sentState(createPort: typeof createSignInPort): Promise<string | null> {
  const navigations: string[] = [];
  const port = createPort(
    'test provider',
    () =>
      new BrowserSessionClient(
        {
          apiBaseUrl: 'https://api.example.test',
          issuer: ISSUER,
          clientId: 'product-web',
          redirectUri: 'https://app.example.test/',
        },
        {
          fetch: () =>
            Promise.resolve(
              Response.json({
                issuer: ISSUER,
                authorization_endpoint: `${ISSUER}/auth`,
                token_endpoint: `${ISSUER}/token`,
              }),
            ),
          crypto: globalThis.crypto,
          localStorage,
          sessionStorage,
          currentUrl: () => 'https://app.example.test/',
          navigate: (url) => {
            navigations.push(url);
          },
          replaceUrl: () => undefined,
          now: () => Date.now(),
        },
      ),
  );
  await port.signIn();
  return new URL(navigations[0] ?? '').searchParams.get('state');
}

afterEach(() => {
  appearance.set(DEFAULT_APPEARANCE);
});

it.each<[ColorMode, RegExp]>([
  ['light', /^ap1\.l\.[\da-f]{64}$/u],
  ['dark', /^ap1\.d\.[\da-f]{64}$/u],
  ['system', /^ap1\.s\.[\da-f]{64}$/u],
])('opens the sign-in page in the %s mode of the app', async (mode, state) => {
  appearance.set({ ...DEFAULT_APPEARANCE, mode });

  await expect(sentState(createSignInPort)).resolves.toMatch(state);
});

it('opens the sign-in page of the next visit in the last used mode', async () => {
  appearance.set({ ...DEFAULT_APPEARANCE, mode: 'dark' });
  vi.resetModules();
  const nextVisit = await import('./provider-client');

  await expect(sentState(nextVisit.createSignInPort)).resolves.toMatch(/^ap1\.d\./u);
});
