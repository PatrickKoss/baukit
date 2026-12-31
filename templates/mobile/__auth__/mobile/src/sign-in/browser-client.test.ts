{% if context.pwa and not context.web %}import { fakeAccessToken } from '@baukit/api-runtime/testing';
import { safeAuthErrorMessage } from '@baukit/auth-native';
import { OidcError } from '@baukit/auth-web';
import { describe, expect, it } from '@jest/globals';

import { shouldReportRenewalError } from '../auth-feedback';
import { heldPage } from '../held-page';
import { refusalReason } from '../sign-in-refusal';
import { browserSignInClient, type BrowserProviderClient } from './browser-client';
import { SessionUnconfirmedError, SignInStoppedError, type SignInClient } from './port';

const tokenOf = (sub: string) => fakeAccessToken({ sub });
const token = tokenOf('user_1');

const flush = () =>
  new Promise<void>((resolve) => {
    setTimeout(resolve, 0);
  });

type Logout = BrowserProviderClient['logout'];
type ExpiredListener = Parameters<BrowserProviderClient['subscribeSessionExpired']>[0];

function fakeProvider() {
  const expired = new Set<ExpiredListener>();
  const provider = {
    login: jest.fn(() => Promise.resolve()),
    handleCallback: jest.fn(() => Promise.resolve(false)),
    accessToken: jest.fn<Promise<string | undefined>, [{ readonly forceRefresh?: boolean }?]>(() =>
      Promise.resolve(token),
    ),
    subscribeSessionExpired: jest.fn((listener: ExpiredListener) => {
      expired.add(listener);
      return () => expired.delete(listener);
    }),
    logout: jest.fn<ReturnType<Logout>, Parameters<Logout>>((options) => {
      options?.onSignedOut?.();
      return Promise.resolve(true);
    }),
    clearSession: jest.fn(),
  };
  const expire = (reason: string) => {
    for (const listener of expired) listener({ type: 'session-expired', reason });
  };
  return { provider, expire };
}

/** Loads the next account at once, as the app does. */
function followNextAccount(client: SignInClient) {
  let running: ReturnType<SignInClient['initialize']> = Promise.resolve(undefined);
  client.subscribeNextAccount?.((restore) => {
    running = restore();
    running.catch(() => undefined);
  });
  return { restored: () => running };
}

describe('browserSignInClient', () => {
  it('builds the provider lazily and publishes the in-memory session', async () => {
    const { provider } = fakeProvider();
    const create = jest.fn(() => provider);
    const client = browserSignInClient(create);
    const sessions: unknown[] = [];
    client.subscribe((session) => sessions.push(session?.subject));

    expect(create).not.toHaveBeenCalled();
    await expect(client.initialize()).resolves.toMatchObject({
      subject: 'user_1',
      accessToken: token,
    });
    await expect(client.accessToken({ forceRefresh: true })).resolves.toBe(token);

    expect(create).toHaveBeenCalledTimes(1);
    expect(provider.handleCallback).toHaveBeenCalledTimes(1);
    expect(provider.accessToken).toHaveBeenLastCalledWith({ forceRefresh: true });
    expect(sessions).toEqual(['user_1']);
    expect(client.session()?.subject).toBe('user_1');
  });

  it.each([
    ['keeps the account from before', () => Promise.resolve(token), 'user_1'],
    ['stays signed out', () => Promise.resolve(undefined), undefined],
    ['stays signed out offline', () => Promise.reject(new Error('offline')), undefined],
  ])('%s when a sign-in stopped, and says so', async (_what, answer, subject) => {
    const { provider } = fakeProvider();
    const cause = new Error('token_exchange_failed');
    provider.handleCallback.mockRejectedValueOnce(cause);
    provider.accessToken.mockImplementation(answer);
    const client = browserSignInClient(() => provider);
    const sessions: unknown[] = [];
    client.subscribe((session) => sessions.push(session?.subject));

    await expect(client.initialize()).rejects.toEqual(new SignInStoppedError({ cause }));

    expect(client.session()?.subject).toBe(subject);
    expect(sessions).toEqual(subject === undefined ? [] : [subject]);
  });

  it.each(['already_signed_in', 'access_denied', 'other'] as const)(
    'keeps the reason %s of a refused sign-in',
    async (reason) => {
      const { provider } = fakeProvider();
      provider.handleCallback.mockRejectedValue(new OidcError('authorization_failed', { reason }));

      await expect(browserSignInClient(() => provider).initialize()).rejects.toMatchObject({
        name: 'SignInStoppedError',
        refusal: reason,
      });
    },
  );

  it.each([
    ['ahead', -86_400],
    ['behind', 86_400],
  ])('counts the lifetime from the receipt when the clock is a day %s', async (_what, skew) => {
    const { provider } = fakeProvider();
    const iat = Math.floor(Date.now() / 1000) + skew;
    provider.accessToken.mockResolvedValue(fakeAccessToken({ sub: 'user_1', iat, exp: iat + 300 }));

    const session = await browserSignInClient(() => provider).initialize();

    expect(session).toBeDefined();
    if (session === undefined) return;
    expect(Math.abs(session.issuedAt - Date.now())).toBeLessThan(5_000);
    expect(session.expiresAt - session.issuedAt).toBe(300_000);
  });

  it('fails with errors that the rest of the app knows', () => {
    const refused = new OidcError('refresh_failed');
    const outage = new OidcError('refresh_failed', { retryable: true });
    const later = Date.now() + 60_000;

    expect(shouldReportRenewalError(refused, later, Date.now())).toBe(true);
    expect(shouldReportRenewalError(outage, later, Date.now())).toBe(false);
    expect(safeAuthErrorMessage(refused)).toBe('OIDC token refresh failed.');
    expect(refusalReason(new OidcError('authorization_failed', { reason: 'access_denied' }))).toBe(
      'access_denied',
    );
  });

  describe('without an answer of the provider', () => {
    const outage = new OidcError('refresh_failed', { retryable: true });
    const exchange = new OidcError('token_exchange_failed', { retryable: true });

    function held() {
      const { provider } = fakeProvider();
      const client = browserSignInClient(() => ({
        ...provider,
        account: () => ({ subject: 'user_1' }),
      }));
      const sessions: unknown[] = [];
      client.subscribe((session) => sessions.push(session?.subject));
      return { provider, client, sessions };
    }

    it('keeps the remembered account without a session, and restores it later', async () => {
      const { provider, client, sessions } = held();
      provider.accessToken.mockRejectedValueOnce(outage);

      await expect(client.initialize()).rejects.toBeInstanceOf(SessionUnconfirmedError);
      expect(client.session()).toBeUndefined();
      expect(sessions).toEqual([]);

      await expect(client.initialize()).resolves.toMatchObject({ subject: 'user_1' });
    });

    it('keeps it when the page load of a vendor SDK fails', async () => {
      const { provider, client } = held();
      provider.handleCallback.mockRejectedValueOnce(outage);
      provider.accessToken.mockRejectedValueOnce(outage);

      await expect(client.initialize()).rejects.toMatchObject({
        name: 'SessionUnconfirmedError',
        cause: undefined,
      });
    });

    it('still tells that a sign-in stopped', async () => {
      const { provider, client } = held();
      provider.handleCallback.mockRejectedValueOnce(exchange);
      provider.accessToken.mockRejectedValueOnce(outage);

      await expect(client.initialize()).rejects.toMatchObject({
        name: 'SessionUnconfirmedError',
        cause: new SignInStoppedError({ cause: exchange }),
      });
    });

    it.each([
      ['nobody is remembered', undefined, outage],
      ['no retry can help', { subject: 'user_1' }, new OidcError('storage_failed')],
      ['the failure is unknown', { subject: 'user_1' }, new Error('bug')],
    ])('passes the failure on when %s', async (_when, account, cause) => {
      const { provider } = fakeProvider();
      provider.accessToken.mockRejectedValue(cause);
      const client = browserSignInClient(() => ({ ...provider, account: () => account }));

      await expect(client.initialize()).rejects.toBe(cause);
    });

    it('resolves without a session when the provider refuses it', async () => {
      const { provider, client } = held();
      provider.accessToken.mockResolvedValue(undefined);

      await expect(client.initialize()).resolves.toBeUndefined();
    });
  });

  it('gives no reason for a sign-in that stopped on this side', async () => {
    const { provider } = fakeProvider();
    provider.handleCallback.mockRejectedValue(new OidcError('callback_state_mismatch'));

    await expect(browserSignInClient(() => provider).initialize()).rejects.toMatchObject({
      name: 'SignInStoppedError',
      refusal: undefined,
    });
  });

  it('ends the session of the provider before the next form, also without a session here', async () => {
    const { provider } = fakeProvider();
    const client = browserSignInClient(() => provider);

    await client.signOutThenSignIn?.({ entry: 'register' });

    expect(provider.logout).toHaveBeenCalledWith(
      expect.objectContaining({ endIdpSession: 'always', thenLogin: { entry: 'register' } }),
    );
    expect(provider.login).not.toHaveBeenCalled();
  });

  it('knows a returning sign-in only from a client that can tell', () => {
    const { provider } = fakeProvider();

    expect(browserSignInClient(() => provider).hasCallback?.()).toBe(false);
    expect(browserSignInClient(() => provider).opensRegistration?.()).toBe(false);
    const returning = { ...provider, hasCallback: () => true, opensRegistration: () => true };
    expect(browserSignInClient(() => returning).hasCallback?.()).toBe(true);
    expect(browserSignInClient(() => returning).opensRegistration?.()).toBe(true);
  });

  it('reports a started login as redirecting and a held session as success', async () => {
    const { provider } = fakeProvider();
    provider.accessToken.mockResolvedValue(undefined);
    await expect(browserSignInClient(() => provider).signIn()).resolves.toEqual({
      status: 'redirecting',
    });
    expect(provider.login).toHaveBeenCalledTimes(1);

    const signedIn = fakeProvider().provider;
    await expect(browserSignInClient(() => signedIn).signIn()).resolves.toEqual({
      status: 'success',
      subject: 'user_1',
    });
  });

  it('forgets the page of a stopped sign-in when another page starts the next one', async () => {
    const { provider } = fakeProvider();
    const client = browserSignInClient(() => provider);

    heldPage.request(undefined);
    await client.signIn();
    expect(provider.login).toHaveBeenLastCalledWith(undefined);

    heldPage.request('/profile');
    await client.signIn({ entry: 'register' });
    expect(provider.login).toHaveBeenLastCalledWith({ entry: 'register', returnRoute: null });

    await client.signIn();
    expect(provider.login).toHaveBeenLastCalledWith(undefined);
  });

  it('forwards expiry the app understands and drops the session for every reason', async () => {
    const { provider, expire } = fakeProvider();
    const client = browserSignInClient(() => provider);
    const sessions: unknown[] = [];
    const reasons: string[] = [];
    client.subscribe((session) => sessions.push(session?.subject));
    client.subscribeSessionExpired((event) => reasons.push(event.reason));
    await client.initialize();

    expire('refresh_rejected');
    expire('signed_out');
    expire('profile_erased');

    expect(reasons).toEqual(['refresh_rejected', 'profile_erased']);
    expect(sessions).toEqual(['user_1', undefined, undefined, undefined]);
  });

  describe('when another tab signs in another account', () => {
    const outage = new OidcError('refresh_failed', { retryable: true });

    async function signedIn() {
      const { provider, expire } = fakeProvider();
      const client = browserSignInClient(() => ({
        ...provider,
        account: () => ({ subject: 'user_2' }),
      }));
      const { restored } = followNextAccount(client);
      const sessions: unknown[] = [];
      const reasons: string[] = [];
      client.subscribe((session) => sessions.push(session?.subject));
      client.subscribeSessionExpired((event) => reasons.push(event.reason));
      await client.initialize();
      return { provider, client, sessions, reasons, expire, restored };
    }

    it('drops the session at once and publishes the next account without an expiry', async () => {
      const { provider, client, sessions, reasons, expire } = await signedIn();
      const next = tokenOf('user_2');
      provider.accessToken.mockResolvedValue(next);

      expire('account_changed');
      expect(client.session()).toBeUndefined();
      await flush();

      expect(client.session()).toMatchObject({ subject: 'user_2', accessToken: next });
      expect(sessions).toEqual(['user_1', undefined, 'user_2']);
      expect(reasons).toEqual([]);
    });

    it('keeps the next account when an older token request ends without a token', async () => {
      const { provider, client, expire } = await signedIn();
      let finish: (token: undefined) => void = () => undefined;
      provider.accessToken.mockReturnValueOnce(
        new Promise((resolve) => {
          finish = resolve;
        }),
      );
      const older = client.accessToken();
      provider.accessToken.mockResolvedValue(tokenOf('user_2'));
      expire('account_changed');
      await flush();

      finish(undefined);
      await expect(older).resolves.toBeUndefined();
      expect(client.session()?.subject).toBe('user_2');
    });

    it('keeps the next account unconfirmed during an outage, and restores it later', async () => {
      const { provider, client, reasons, expire, restored } = await signedIn();
      provider.accessToken.mockRejectedValueOnce(outage);

      expire('account_changed');
      await expect(restored()).rejects.toBeInstanceOf(SessionUnconfirmedError);

      expect(client.session()).toBeUndefined();
      expect(reasons).toEqual([]);
      provider.accessToken.mockResolvedValue(tokenOf('user_2'));
      await expect(client.initialize()).resolves.toMatchObject({ subject: 'user_2' });
    });

    it('does not repeat that a sign-in stopped before', async () => {
      const { provider, client, expire, restored } = await signedIn();
      provider.handleCallback.mockRejectedValue(new OidcError('token_exchange_failed'));
      await expect(client.initialize()).rejects.toBeInstanceOf(SignInStoppedError);

      expire('account_changed');

      await expect(restored()).resolves.toMatchObject({ subject: 'user_1' });
    });

    it.each([
      ['fails', () => Promise.reject(outage)],
      ['ends without a token', () => Promise.resolve(undefined)],
    ])('restores the next account when the running restore %s', async (_how, answer) => {
      const { provider, client, expire } = await signedIn();
      provider.accessToken.mockImplementationOnce(() => {
        expire('account_changed');
        provider.accessToken.mockResolvedValue(tokenOf('user_2'));
        return answer();
      });

      await expect(client.initialize()).resolves.toMatchObject({ subject: 'user_2' });
    });
  });

  describe('while a token is on its way', () => {
    function pendingToken() {
      const { provider, expire } = fakeProvider();
      const client = browserSignInClient(() => provider);
      followNextAccount(client);
      const reasons: string[] = [];
      client.subscribeSessionExpired((event) => reasons.push(event.reason));
      const settle: { resolve?: (token: string) => void; reject?: (error: Error) => void } = {};
      const hold = () =>
        provider.accessToken.mockReturnValueOnce(
          new Promise((resolve, reject) => {
            Object.assign(settle, { resolve, reject });
          }),
        );
      return { client, reasons, expire, settle, hold };
    }

    it.each([
      ['a sign-out', (client: SignInClient) => client.signOut()],
      ['a clear', (client: SignInClient) => client.clearSession()],
    ])('reports no expiry of the next account after %s', async (_what, end) => {
      const { client, reasons, expire, settle, hold } = pendingToken();
      await client.initialize();
      hold();
      expire('account_changed');
      await end(client);

      settle.reject?.(new Error('offline'));
      await flush();

      expect(reasons).toEqual([]);
      expect(client.session()).toBeUndefined();
    });

    it('reports the expiry of the next account once', async () => {
      const { client, reasons, expire, settle, hold } = pendingToken();
      await client.initialize();
      hold();
      expire('account_changed');
      expire('refresh_rejected');

      settle.reject?.(new Error('offline'));
      await flush();

      expect(reasons).toEqual(['refresh_rejected']);
    });

    it.each([
      ['a sign-out', (client: SignInClient) => client.signOut()],
      ['a clear', (client: SignInClient) => client.clearSession()],
      [
        'an expiry',
        (_client: SignInClient, expire: (reason: string) => void) => {
          expire('signed_out');
          return Promise.resolve();
        },
      ],
    ])('publishes no token that arrives after %s', async (_what, end) => {
      const { client, expire, settle, hold } = pendingToken();
      await client.initialize();
      hold();
      const request = client.accessToken({ forceRefresh: true });
      await end(client, expire);

      settle.resolve?.(token);

      await expect(request).resolves.toBeUndefined();
      expect(client.session()).toBeUndefined();
    });
  });

  it('maps sign-out and clearing onto the provider', async () => {
    const { provider } = fakeProvider();
    const client = browserSignInClient(() => provider);
    await expect(client.signOut()).resolves.toEqual({ providerLogout: 'completed' });

    provider.logout.mockResolvedValueOnce(false);
    await expect(client.signOut()).resolves.toEqual({ providerLogout: 'unavailable' });

    const erased = { profileId: 'profile-a' };
    await client.clearSession({ reason: 'profile_erased', erased });
    expect(provider.clearSession).toHaveBeenCalledWith({ reason: 'profile_erased', erased });
  });

  it('keeps the session when the provider could not end it', async () => {
    const { provider } = fakeProvider();
    const client = browserSignInClient(() => provider);
    await client.initialize();
    const changes = jest.fn();
    client.subscribe(changes);
    provider.logout.mockRejectedValueOnce(new Error('offline'));

    await expect(client.signOut()).resolves.toEqual({ providerLogout: 'failed' });

    expect(client.session()).toBeDefined();
    expect(changes).not.toHaveBeenCalled();

    await client.signOut();
    expect(client.session()).toBeUndefined();
  });

  it('keeps the account that signed in while the one before was signing out', async () => {
    const { provider, expire } = fakeProvider();
    const client = browserSignInClient(() => provider);
    followNextAccount(client);
    client.subscribeSessionExpired(jest.fn());
    await client.initialize();
    provider.logout.mockImplementationOnce(async () => {
      provider.accessToken.mockResolvedValue(tokenOf('user_2'));
      expire('account_changed');
      await flush();
      return false;
    });

    await expect(client.signOut()).resolves.toEqual({ providerLogout: 'unavailable' });

    expect(client.session()?.subject).toBe('user_2');
  });

  it('names the erased profile of the provider event', () => {
    const { provider } = fakeProvider();
    const listener = jest.fn();
    browserSignInClient(() => provider).subscribeSessionExpired(listener);
    const event = {
      type: 'session-expired',
      reason: 'profile_erased',
      erased: { profileId: 'profile-a' },
    } as const;

    provider.subscribeSessionExpired.mock.lastCall?.[0](event);

    expect(listener).toHaveBeenCalledWith(event);
  });

  it('clears the published session when the provider no longer has a token', async () => {
    const { provider } = fakeProvider();
    const client = browserSignInClient(() => provider);
    const sessions: unknown[] = [];
    client.subscribe((session) => sessions.push(session?.subject));
    await client.initialize();

    provider.accessToken.mockResolvedValueOnce(undefined);
    await expect(client.accessToken()).resolves.toBeUndefined();

    expect(sessions).toEqual(['user_1', undefined]);
  });
});
{% endif %}