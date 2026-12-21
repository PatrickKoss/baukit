import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ClerkWebClient } from './clerk.js';
import { WorkOsWebClient } from './workos.js';

const LIMIT_MS = 10_000;
const REDIRECT_URI = 'https://app.test';

const vendor = vi.hoisted(() => ({
  user: undefined as { id: string } | null | undefined,
  report: undefined as (() => void) | undefined,
  answer: () => Promise.resolve(),
  load: () => Promise.resolve(),
  requests: 0,
  navigations: [] as string[],
}));

vi.mock('@clerk/clerk-js', () => ({
  Clerk: class {
    client = { signedInSessions: [] };
    load = () => vendor.load();
    get user() {
      return vendor.user;
    }
    get session() {
      return vendor.user && { getToken: () => Promise.resolve('token') };
    }
    addListener(listener: (state: { user: { id: string } | null | undefined }) => void) {
      vendor.report = () => {
        listener({ user: vendor.user });
      };
    }
    navigate = (to: string) => {
      vendor.navigations.push(to);
      return Promise.resolve();
    };
    async signOut(onEnded: () => void) {
      vendor.requests += 1;
      vendor.user = undefined;
      await vendor.answer();
      onEnded();
      vendor.user = null;
      vendor.report?.();
    }
  },
}));

/** AuthKit drops its session before it asks WorkOS and rejects when it has none. */
vi.mock('@workos-inc/authkit-js', () => ({
  createClient: async () => {
    await vendor.load();
    return {
      getUser: () => vendor.user ?? null,
      getAccessToken: () => Promise.resolve('token'),
      signOut: () => {
        if (vendor.user == null) return Promise.reject(new Error('NoSessionError'));
        vendor.requests += 1;
        vendor.user = null;
        return vendor.answer();
      },
    };
  },
  LoginRequiredError: class extends Error {},
  RefreshError: class extends Error {},
}));

function pending() {
  let settle: () => void = () => undefined;
  const promise = new Promise<void>((resolve) => {
    settle = resolve;
  });
  return { promise, settle };
}

const workos = () => new WorkOsWebClient({ clientId: 'client_app', redirectUri: REDIRECT_URI });
const clerk = () => new ClerkWebClient({ publishableKey: 'pk_test', redirectUri: REDIRECT_URI });

beforeEach(() => {
  vi.useFakeTimers();
  vendor.user = { id: 'alice' };
  vendor.answer = () => Promise.resolve();
  vendor.load = () => Promise.resolve();
  vendor.requests = 0;
  vendor.navigations = [];
});
afterEach(() => {
  vi.useRealTimers();
});

describe.each([
  ['WorkOS', workos],
  ['Clerk', clerk],
] as const)('%s sign-out', (_name, create) => {
  it('runs once for a double click', async () => {
    const client = create();
    await client.handleCallback();
    const request = pending();
    vendor.answer = () => request.promise;
    const onSignedOut = vi.fn();

    const both = Promise.all([client.logout({ onSignedOut }), client.logout({ onSignedOut })]);
    await vi.advanceTimersByTimeAsync(100);
    const during = client.logout({ onSignedOut });
    request.settle();

    await expect(both).resolves.toEqual([true, true]);
    await expect(during).resolves.toBe(true);
    expect(vendor.requests).toBe(1);
    expect(onSignedOut).toHaveBeenCalledOnce();
    expect(client.hasSession()).toBe(false);
  });

  it('can run again for the next account', async () => {
    const client = create();
    await client.handleCallback();
    await client.logout();
    vendor.user = { id: 'bob' };
    const next = create();
    await next.handleCallback();

    await expect(next.logout()).resolves.toBe(true);

    expect(vendor.requests).toBe(2);
  });

  it('fails in time when the SDK does not load, and does not sign out later', async () => {
    const client = create();
    const load = pending();
    vendor.load = () => load.promise;

    const failed = expect(client.logout()).rejects.toMatchObject({
      code: 'logout_failed',
      retryable: true,
    });
    await vi.advanceTimersByTimeAsync(LIMIT_MS);
    await failed;
    load.settle();
    await vi.advanceTimersByTimeAsync(LIMIT_MS);

    expect(vendor.requests).toBe(0);
  });
});

describe('WorkOS sign-out that gets no answer', () => {
  it('ends signed out, because AuthKit already dropped its session', async () => {
    const client = workos();
    await client.handleCallback();
    vendor.answer = () => pending().promise;
    const onSignedOut = vi.fn();

    const logout = client.logout({ onSignedOut });
    await vi.advanceTimersByTimeAsync(LIMIT_MS);

    await expect(logout).resolves.toBe(true);
    expect(onSignedOut).toHaveBeenCalledOnce();
    expect(client.hasSession()).toBe(false);
  });

  it('counts a session that AuthKit no longer has as signed out', async () => {
    const client = workos();
    await client.handleCallback();
    vendor.user = null;
    const onSignedOut = vi.fn();

    await expect(client.logout({ onSignedOut })).resolves.toBe(true);

    expect(onSignedOut).toHaveBeenCalledOnce();
  });
});

describe('Clerk sign-out while another account signs in', () => {
  it('leaves the new account signed in, which can sign out on its own', async () => {
    const client = clerk();
    await client.handleCallback();
    vendor.report?.();
    const reasons: string[] = [];
    client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
    const request = pending();
    vendor.answer = () => request.promise;
    const onSignedOut = vi.fn();

    const first = client.logout({ onSignedOut });
    await vi.advanceTimersByTimeAsync(1);
    vendor.user = { id: 'bob' };
    vendor.report?.();
    expect(reasons).toEqual(['account_changed']);
    vendor.answer = () => Promise.resolve();
    const second = client.logout({ onSignedOut });
    await expect(second).resolves.toBe(true);

    expect(vendor.requests).toBe(2);
    expect(onSignedOut).toHaveBeenCalledOnce();
    await vi.advanceTimersByTimeAsync(LIMIT_MS);
    await expect(first).resolves.toBe(false);
    expect(onSignedOut).toHaveBeenCalledOnce();
  });
});

describe('Clerk sign-out that gets no answer', () => {
  it('keeps the account until Clerk reports that nobody is signed in', async () => {
    const client = clerk();
    await client.handleCallback();
    vendor.report?.();
    const reasons: string[] = [];
    client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
    const request = pending();
    vendor.answer = () => request.promise;
    const onSignedOut = vi.fn();

    const failed = expect(client.logout({ onSignedOut })).rejects.toMatchObject({
      code: 'logout_failed',
      retryable: true,
    });
    await vi.advanceTimersByTimeAsync(LIMIT_MS);
    await failed;

    expect(onSignedOut).not.toHaveBeenCalled();
    expect(client.hasSession()).toBe(true);
    await expect(client.accessToken()).resolves.toBe('token');

    request.settle();
    await vi.advanceTimersByTimeAsync(1);
    expect(client.hasSession()).toBe(false);
    expect(reasons).toEqual(['signed_out']);
  });
});
