// @vitest-environment jsdom
import { BrowserSessionClient } from '@baukit/auth-web';
import { expect, it, vi } from 'vitest';

import { createSignInPort } from './provider-client';

const APP = 'https://app.example.test/';

function openTab(answer: () => Response) {
  const create = vi.fn(
    () =>
      new BrowserSessionClient(
        {
          apiBaseUrl: 'https://api.example.test',
          issuer: 'https://login.example.test/realms/product',
          clientId: 'product-web',
          redirectUri: APP,
        },
        {
          fetch: () => Promise.resolve(answer()),
          crypto: globalThis.crypto,
          localStorage,
          sessionStorage,
          currentUrl: () => APP,
          navigate: () => undefined,
          replaceUrl: () => undefined,
          now: () => Date.now(),
        },
      ),
  );
  return { port: createSignInPort('test provider', create), create };
}

it.each([
  ['an answer of the wrong shape once', () => Response.json({}), 1],
  ['no login page of a network', () => new Response('<html>Sign in</html>'), 0],
  ['no outage', () => new Response('{}', { status: 503 }), 0],
])('tells %s, also to a listener from before the first use', async (_what, answer, times) => {
  const { port, create } = openTab(answer);
  const listener = vi.fn();
  const stopped = vi.fn();
  port.subscribeFailure?.(listener);
  port.subscribeFailure?.(stopped)();
  expect(create).not.toHaveBeenCalled();

  await expect(port.signIn()).rejects.toMatchObject({ name: 'OidcError' });
  await expect(port.signIn()).rejects.toMatchObject({ name: 'OidcError' });

  expect(listener).toHaveBeenCalledTimes(times);
  expect(stopped).not.toHaveBeenCalled();
});
