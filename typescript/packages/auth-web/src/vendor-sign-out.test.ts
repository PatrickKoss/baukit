import { LoginRequiredError } from '@workos-inc/authkit-js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ClerkWebClient } from './clerk.js';
import { WorkOsWebClient } from './workos.js';

const LIMIT_MS = 10_000;
const REDIRECT_URI = 'https://app.test';

const vendor = vi.hoisted(() => ({
  user: undefined as { id: string } | null | undefined,
  report: undefined as (() => void) | undefined,
  refuseRenewal: undefined as (() => void) | undefined,
  answer: () => Promise.resolve(),
  load: () => Promise.resolve(),
  token: (): Promise<string | null> => Promise.resolve('token'),
  requests: 0,
  navigations: [] as string[],
}));

vi.mock('@clerk/clerk-js', () => ({
  Clerk: class {
    client = { signedInSessions: [] as unknown[] };
    load = () => vendor.load();
    loaded = true;
    get user() {
      return vendor.user;
    }
    get session() {
      return vendor.user && { getToken: () => vendor.token() };
    }
    addListener(listener: (state: { user: { id: string } | null | undefined }) => void) {
      vendor.report = () => {
        listener({ user: vendor.user });
      };
    }
    redirectToSignIn = () => Promise.resolve();
    navigate = (to: string) => {
      vendor.navigations.push(to);
      return Promise.resolve();
    };
    async signOut(onEnded: () => void) {
      vendor.requests += 1;
      this.client = {
        signedInSessions: [{ user: vendor.user, getToken: () => vendor.token() }],
      };
      vendor.user = undefined;
      await vendor.answer();
      this.client = { signedInSessions: [] };
      onEnded();
      vendor.user = null;
      vendor.report?.();
    }
  },
}));

/** AuthKit drops its session before it asks WorkOS and rejects when it has none. */
vi.mock('@workos-inc/authkit-js', () => ({
  createClient: async (
    _clientId: string,
    options: {
      onRefresh: (response: { user: { id: string } }) => void;
      onRefreshFailure: () => void;
    },
  ) => {
    await vendor.load();
    vendor.report = () => {
      if (vendor.user != null) options.onRefresh({ user: vendor.user });
    };
    vendor.refuseRenewal = options.onRefreshFailure;
    return {
      getUser: () => vendor.user ?? null,
      getAccessToken: () => vendor.token(),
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
  vendor.token = () => Promise.resolve('token');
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

  it('does not wait for itself when onSignedOut signs out again', async () => {
    const client = create();
    await client.handleCallback();
    const nested: boolean[] = [];

    const logout = client.logout({
      onSignedOut: async () => {
        nested.push(await client.logout());
      },
    });

    await expect(logout).resolves.toBe(true);
    expect(nested).toEqual([false]);
    expect(vendor.requests).toBe(1);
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

describe('Clerk sign-in after the local session ended', () => {
  async function signedInAsAlice() {
    const client = clerk();
    await client.handleCallback();
    vendor.report?.();
    return client;
  }
  async function signInAs(client: ClerkWebClient, id: string) {
    await client.login();
    vendor.user = { id };
    vendor.report?.();
  }

  it.each(['alice', 'bob'])('lets %s sign out while onSignedOut still runs', async (next) => {
    const client = await signedInAsAlice();
    const closing = pending();
    const first = client.logout({ onSignedOut: () => closing.promise });
    await vi.advanceTimersByTimeAsync(1);
    await signInAs(client, next);
    expect(client.hasSession()).toBe(true);

    await expect(client.logout()).resolves.toBe(true);

    expect(client.hasSession()).toBe(false);
    closing.settle();
    await expect(first).resolves.toBe(true);
    expect(vendor.requests).toBe(2);
  });

  it('keeps the next account when the answer to the old sign-out arrives', async () => {
    const client = await signedInAsAlice();
    const request = pending();
    vendor.answer = () => request.promise;
    const onSignedOut = vi.fn();
    const first = client.logout({ onSignedOut });
    await vi.advanceTimersByTimeAsync(1);
    client.clearSession();
    await signInAs(client, 'bob');
    vendor.report = undefined;

    await vi.advanceTimersByTimeAsync(LIMIT_MS);

    await expect(first).resolves.toBe(false);
    expect(onSignedOut).not.toHaveBeenCalled();
    expect(client.hasSession()).toBe(true);
  });
});

describe('WorkOS token call that is refused late', () => {
  it('keeps the account that signed in meanwhile', async () => {
    const client = workos();
    await client.handleCallback();
    vendor.report?.();
    const reasons: string[] = [];
    client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
    const refusal = pending();
    vendor.token = async () => {
      await refusal.promise;
      throw new LoginRequiredError();
    };
    const late = client.accessToken();
    await vi.advanceTimersByTimeAsync(1);
    vendor.user = { id: 'bob' };
    vendor.report?.();

    refusal.settle();

    await expect(late).resolves.toBeUndefined();
    expect(client.hasSession()).toBe(true);
    expect(reasons).toEqual(['account_changed']);
  });
});

describe('Clerk sign-outs of two accounts at the same time', () => {
  /** Bob signs in and out while the request for alice still runs. */
  async function twoSignOuts() {
    const client = clerk();
    await client.handleCallback();
    vendor.report?.();
    const reasons: string[] = [];
    client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
    const [alice, bob] = [pending(), pending()];
    vendor.answer = () => alice.promise;
    const first = client.logout();
    await vi.advanceTimersByTimeAsync(1);
    vendor.user = { id: 'bob' };
    vendor.report?.();
    vendor.answer = () => bob.promise;
    const second = client.logout();
    await vi.advanceTimersByTimeAsync(1);
    return { client, reasons, alice, bob, first, second };
  }

  it('sends one request for a double click after the earlier one ended', async () => {
    const { client, alice, bob, first, second } = await twoSignOuts();
    vendor.report = undefined;
    alice.settle();
    await expect(first).resolves.toBe(false);

    const again = client.logout();
    await vi.advanceTimersByTimeAsync(1);
    bob.settle();

    await expect(Promise.all([second, again])).resolves.toEqual([true, true]);
    expect(vendor.requests).toBe(2);
  });

  it('does not report the own sign-out as one from outside', async () => {
    const { client, reasons, alice, bob, first, second } = await twoSignOuts();
    alice.settle();
    await expect(first).resolves.toBe(false);
    bob.settle();

    await expect(second).resolves.toBe(true);
    expect(reasons).toEqual(['account_changed']);
    expect(client.hasSession()).toBe(false);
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

describe.each([
  ['WorkOS', workos, () => Promise.reject(new LoginRequiredError())],
  ['Clerk', clerk, () => Promise.resolve(null)],
] as const)('%s token call that is refused during the own sign-out', (_name, create, refuse) => {
  it('reports nothing', async () => {
    const client = create();
    await client.handleCallback();
    vendor.report?.();
    const reasons: string[] = [];
    client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
    const request = pending();
    vendor.answer = () => request.promise;
    const logout = client.logout();
    await vi.advanceTimersByTimeAsync(1);
    vendor.token = refuse;

    await expect(client.accessToken({ forceRefresh: true })).resolves.toBeUndefined();
    request.settle();

    await expect(logout).resolves.toBe(true);
    expect(client.hasSession()).toBe(false);
    expect(reasons).toEqual([]);
  });

  it('reports the refusal at the next token call when the sign-out fails', async () => {
    const client = create();
    await client.handleCallback();
    vendor.report?.();
    const reasons: string[] = [];
    client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
    vendor.answer = () => pending().promise;
    const failed = client.logout();
    const isRefused = expect(failed).rejects.toMatchObject({ code: 'logout_failed' });
    await vi.advanceTimersByTimeAsync(1);
    vendor.token = refuse;
    await expect(client.accessToken({ forceRefresh: true })).resolves.toBeUndefined();
    vendor.user = { id: 'alice' };
    await vi.advanceTimersByTimeAsync(LIMIT_MS);
    await isRefused;
    expect(reasons).toEqual([]);

    await expect(client.accessToken()).resolves.toBeUndefined();
    expect(reasons).toEqual(['refresh_rejected']);
    expect(client.hasSession()).toBe(false);
  });
});

it('WorkOS reports a refused renewal, but not during the own sign-out', async () => {
  const reasons: string[] = [];
  const signIn = async () => {
    vendor.user = { id: 'alice' };
    const client = workos();
    await client.handleCallback();
    client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
    return client;
  };
  const leaving = await signIn();
  const request = pending();
  vendor.answer = () => request.promise;
  const logout = leaving.logout();
  await vi.advanceTimersByTimeAsync(1);
  vendor.refuseRenewal?.();
  request.settle();
  await expect(logout).resolves.toBe(true);
  expect(reasons).toEqual([]);

  await signIn();
  vendor.refuseRenewal?.();
  expect(reasons).toEqual(['refresh_rejected']);
});
