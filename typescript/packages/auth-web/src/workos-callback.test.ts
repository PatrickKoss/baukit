// @vitest-environment jsdom

import type * as AuthKit from '@workos-inc/authkit-js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { WorkOsWebClient } from './workos.js';

const page = vi.hoisted((): { close: () => void; openSignIn: () => Promise<void> } => ({
  close: () => undefined,
  openSignIn: vi.fn(() => Promise.resolve()),
}));
vi.mock('@workos-inc/authkit-js', async (importOriginal) => {
  const original = await importOriginal<typeof AuthKit>();
  return {
    ...original,
    createClient: async (...parameters: Parameters<typeof original.createClient>) => {
      const sdk = await original.createClient(...parameters);
      sdk.signIn = page.openSignIn;
      page.close = () => {
        sdk.dispose();
      };
      return sdk;
    },
  };
});

const APP = `${window.location.origin}/`;
const SECOND_MS = 1_000;
const TOKEN_LIFETIME_S = 300;

function unsignedToken(claims: object): string {
  const encoded = [{ alg: 'none' }, claims].map((part) =>
    btoa(JSON.stringify(part)).replace(/=+$/u, ''),
  );
  return `${encoded.join('.')}.signature`;
}

const exchange = vi.fn<(url: string, init?: RequestInit) => Promise<Response>>();
const client = () => new WorkOsWebClient({ clientId: 'client_app', redirectUri: APP });
const open = (link: string) => {
  window.history.replaceState(null, '', link);
};

beforeEach(() => {
  const now = Math.floor(Date.now() / SECOND_MS);
  exchange.mockReset().mockImplementation(() =>
    Promise.resolve(
      Response.json({
        user: { id: 'user_alice' },
        access_token: unsignedToken({ sid: 's', iat: now, exp: now + TOKEN_LIFETIME_S }),
        refresh_token: 'refresh',
      }),
    ),
  );
  vi.mocked(page.openSignIn).mockClear();
  vi.stubGlobal('fetch', exchange);
  sessionStorage.setItem('workos:code-verifier', 'verifier');
});
afterEach(() => {
  page.close();
  vi.unstubAllGlobals();
  sessionStorage.clear();
  localStorage.clear();
});

describe('a sign-in that WorkOS does not finish', () => {
  const FAILED = { name: 'OidcError', code: 'token_exchange_failed', retryable: false };
  const REFUSED = () => Promise.resolve(new Response('{"error":"invalid_grant"}', { status: 400 }));

  it.each([
    ['cannot be reached', () => Promise.reject(new TypeError('Failed to fetch'))],
    ['is down', () => Promise.resolve(new Response('{}', { status: 503 }))],
    ['refuses the code', REFUSED],
  ])('is reported when WorkOS %s', async (_why, answer) => {
    exchange.mockImplementation(answer);
    open('/?code=one-time');
    const auth = client();

    await expect(auth.handleCallback()).rejects.toMatchObject(FAILED);

    expect(window.location.href).toBe(APP);
    expect(auth.hasSession()).toBe(false);
    await expect(auth.accessToken()).resolves.toBeUndefined();
  });

  it('is reported after the address was cleaned for the router', async () => {
    exchange.mockImplementation(REFUSED);
    open('/?code=one-time');
    const auth = client();
    auth.takeCallback();

    await expect(auth.handleCallback()).rejects.toMatchObject(FAILED);
  });

  it('keeps the account that was signed in before', async () => {
    localStorage.setItem(
      'baukit-workos:client_app:account',
      JSON.stringify({ subject: 'user_alice', signedInAt: Date.now() }),
    );
    exchange.mockImplementationOnce(REFUSED);
    open('/?code=one-time');
    const auth = client();
    const reasons: string[] = [];
    auth.subscribeSessionExpired(({ reason }) => reasons.push(reason));

    await expect(auth.handleCallback()).rejects.toMatchObject(FAILED);

    await expect(auth.accessToken()).resolves.toMatch(/\.signature$/u);
    expect(auth.account()?.subject).toBe('user_alice');
    expect(reasons).toEqual([]);
  });

  it.each([
    ['a page without a code', '/', true],
    ['a link with a code this tab did not ask for', '/?code=foreign', false],
    ['another page with a code', '/items?code=voucher', true],
  ])('is not reported on %s', async (_what, link, hasStarted) => {
    if (!hasStarted) sessionStorage.clear();
    open(link);
    await expect(client().handleCallback()).resolves.toBe(false);
    expect(exchange).not.toHaveBeenCalled();
  });
});

describe('a sign-in that WorkOS refuses', () => {
  const DESCRIPTION = 'internal details of the tenant';
  const refusal = (error: string) =>
    `/?tab=one&error=${error}&error_description=${encodeURIComponent(DESCRIPTION)}&state=%7B%7D`;

  it.each([
    ['access_denied', 'access_denied'],
    ['server_error', 'other'],
    ['', 'other'],
  ])('is reported for the answer "%s" and leaves the address', async (error, reason) => {
    open(refusal(error));
    const auth = client();

    const cause: unknown = await auth.handleCallback().catch((failure: unknown) => failure);

    expect(cause).toMatchObject({ name: 'OidcError', code: 'authorization_failed', reason });
    expect(cause).toMatchObject({ retryable: false });
    expect(String(cause) + JSON.stringify(cause)).not.toContain(DESCRIPTION);
    expect(window.location.href).toBe(`${APP}?tab=one`);
    await expect(auth.handleCallback()).rejects.toMatchObject({ reason });
  });

  it('is reported after the address was cleaned for the router', async () => {
    open(refusal('access_denied'));
    const auth = client();
    auth.takeCallback();

    expect(window.location.href).toBe(`${APP}?tab=one`);
    await expect(auth.handleCallback()).rejects.toMatchObject({ reason: 'access_denied' });
  });

  it('keeps the account that was signed in before', async () => {
    localStorage.setItem(
      'baukit-workos:client_app:account',
      JSON.stringify({ subject: 'user_alice', signedInAt: Date.now() }),
    );
    open(refusal('access_denied'));
    const auth = client();

    await expect(auth.handleCallback()).rejects.toMatchObject({ reason: 'access_denied' });

    await expect(auth.accessToken()).resolves.toMatch(/\.signature$/u);
    expect(auth.account()?.subject).toBe('user_alice');
  });

  it('can start over, although AuthKit has no session to sign out', async () => {
    open(refusal('access_denied'));
    const auth = client();
    await expect(auth.handleCallback()).rejects.toMatchObject({ reason: 'access_denied' });
    const onSignedOut = vi.fn();

    await expect(auth.logout({ onSignedOut })).resolves.toBe(true);
    expect(page.openSignIn).not.toHaveBeenCalled();

    await auth.logout({ onSignedOut, thenLogin: { entry: 'login' } });
    expect(onSignedOut).toHaveBeenCalledTimes(2);
    expect(page.openSignIn).toHaveBeenCalledOnce();
  });

  it('is not reported for a link this tab did not ask for, which leaves the address too', async () => {
    sessionStorage.clear();
    open(refusal('access_denied'));
    await expect(client().handleCallback()).resolves.toBe(false);
    expect(window.location.href).toBe(`${APP}?tab=one`);
  });

  it('is reported once for one sign-in, so a later link says nothing', async () => {
    open(refusal('access_denied'));
    await expect(client().handleCallback()).rejects.toMatchObject({ reason: 'access_denied' });

    open(refusal('access_denied'));
    await expect(client().handleCallback()).resolves.toBe(false);
  });

  it('is not reported on another page with an error in the address', async () => {
    open('/items?error=access_denied');
    await expect(client().handleCallback()).resolves.toBe(false);
    expect(window.location.href).toBe(`${APP}items?error=access_denied`);
  });
});

describe('takeCallback with the AuthKit SDK', () => {
  it('cleans the address at once and still signs in with the answer', async () => {
    open('/?code=one-time&state=%7B%7D&tab=one');
    const auth = client();
    auth.takeCallback();

    expect(window.location.href).toBe(`${APP}?tab=one`);
    await expect(auth.handleCallback()).resolves.toBe(true);
    expect(exchange).toHaveBeenCalledOnce();
    expect(exchange.mock.lastCall?.[1]?.body).toContain('one-time');
  });

  it('leaves the address to the router while the sign-in runs', async () => {
    open('/?code=one-time');
    const auth = client();
    auth.takeCallback();
    open('/sign-in');
    await auth.handleCallback();
    expect(window.location.href).toBe(`${APP}sign-in`);
  });

  it('takes a refused sign-in out of the address', () => {
    open('/?error=access_denied&error_description=no');
    client().takeCallback();
    expect(window.location.href).toBe(APP);
    expect(exchange).not.toHaveBeenCalled();
  });

  it('leaves another page alone', () => {
    open('/items?code=c');
    client().takeCallback();
    expect(window.location.href).toBe(`${APP}items?code=c`);
    expect(exchange).not.toHaveBeenCalled();
  });
});
