{% if context.pwa and not context.web %}import { OidcError } from '@baukit/auth-web';
import { expect, it, jest } from '@jest/globals';

import { browserSignInClient } from './browser-client';

type Listener = (failure: Error) => void;

/** A vendor client that hides what went wrong behind a retryable error. */
function brokenProvider(cause: Error) {
  const provider: { tell?: Listener } = {};
  const refresh = () => {
    provider.tell?.(cause);
    return Promise.reject(new OidcError('refresh_failed', { retryable: true }));
  };
  return jest.fn(() => ({
    login: () => Promise.resolve(),
    handleCallback: refresh,
    account: () => ({ subject: 'user_1' }),
    accessToken: refresh,
    subscribeSessionExpired: () => () => undefined,
    subscribeFailure: (listener: Listener) => {
      provider.tell = listener;
      return () => undefined;
    },
    logout: () => Promise.resolve(true),
    clearSession: () => undefined,
  }));
}

it('tells why the session could not be confirmed, also to a listener from before the first use', async () => {
  const cause = new Error('unexpected');
  const create = brokenProvider(cause);
  const client = browserSignInClient(create);
  const told: Error[] = [];
  const stopped: Error[] = [];
  client.subscribeFailure?.((failure) => told.push(failure));
  client.subscribeFailure?.((failure) => stopped.push(failure))();
  expect(create).not.toHaveBeenCalled();

  await expect(client.accessToken()).rejects.toMatchObject({ code: 'refresh_failed' });
  expect(told).toEqual([cause]);

  told.length = 0;
  await expect(client.initialize()).rejects.toMatchObject({ name: 'SessionUnconfirmedError' });
  expect(new Set(told)).toEqual(new Set([cause]));
  expect(stopped).toEqual([]);
});
{% endif %}