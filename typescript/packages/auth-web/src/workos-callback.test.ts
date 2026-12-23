// @vitest-environment jsdom

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { WorkOsWebClient } from './workos.js';

const APP = `${window.location.origin}/`;
const SECOND_MS = 1_000;
const TOKEN_LIFETIME_S = 300;

function unsignedToken(claims: object): string {
  return `header.${btoa(JSON.stringify(claims)).replace(/=+$/u, '')}.signature`;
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
  vi.stubGlobal('fetch', exchange);
  sessionStorage.setItem('workos:code-verifier', 'verifier');
});
afterEach(() => {
  vi.unstubAllGlobals();
  sessionStorage.clear();
  localStorage.clear();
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
