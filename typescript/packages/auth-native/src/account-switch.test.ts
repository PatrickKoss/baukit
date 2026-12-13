import { PurchaseSession, type PurchasesPort } from '@baukit/purchases-core';
import { describe, expect, it } from 'vitest';

import { AccountAnalytics, PushRegistration, type PushDeviceSource } from './account.js';
import {
  FakePushServer,
  held,
  memoryTokens,
  settle,
  signedIn,
  unauthorized,
} from './test-support/accounts.js';

const TOKEN = 'ExpoPushToken[device]';

function setupPush(currentToken: PushDeviceSource['currentToken'] = () => Promise.resolve(TOKEN)) {
  const tokens = memoryTokens();
  const push = new PushRegistration({
    source: { platform: 'ios', currentToken },
    tokens,
    installSecret: () => Promise.resolve('install-secret'),
  });
  return { push, tokens, server: new FakePushServer() };
}

describe('the profile and the session when the account changes', () => {
  it('deletes no profile when the account changes before the request', async () => {
    const { server, api, switchTo } = signedIn('alice');
    const flush = held();
    const deletion = flush.pending.then(() => api('/me', { method: 'DELETE' }));
    switchTo('bob');
    flush.finish();

    await expect(deletion).rejects.toThrow();
    expect(server.requests).toEqual([]);
  });

  it.each(['profile_erased', 'unauthorized'])(
    'keeps the new account when the old one gets %s late',
    async (code) => {
      const { client, server, api, switchTo } = signedIn('alice');
      const request = server.hold('alice DELETE /me');
      const deletion = expect(api('/me', { method: 'DELETE' })).rejects.toThrow();
      await request.arrived;
      switchTo('bob');
      request.answer(unauthorized(code));
      await deletion;

      expect(client.session()?.subject).toBe('bob');
      expect(server.requests).toEqual(['alice DELETE /me']);
    },
  );

  it('keeps the new account when the old sign-out waited for the push server', async () => {
    const { client, account, switchTo } = signedIn('alice');
    const unregister = held();
    const signOut = unregister.pending.then(() => account.signOut());
    switchTo('bob');
    unregister.finish();
    await signOut;

    expect(client.session()?.subject).toBe('bob');
  });
});

describe('the push registration when requests overlap', () => {
  it('leaves the device unregistered when sign-out overtakes a registration', async () => {
    const { account } = signedIn('alice');
    const { push, tokens, server } = setupPush();
    const request = held();
    const api = server.api(account, () => request.pending);
    const calls = [push.register(account, api)];
    await settle();
    calls.push(push.unregister(account, api));
    await settle();
    request.finish();
    await Promise.all(calls);

    expect(server.owner).toBeUndefined();
    expect(tokens.value()).toBeNull();
  });

  it('does not wait for the permission prompt on sign-out', async () => {
    const { account } = signedIn('alice');
    const prompt = held();
    const { push, tokens, server } = setupPush(() => prompt.pending.then(() => TOKEN));
    const registered = push.register(account, server.api(account));
    await push.unregister(account, server.api(account));
    prompt.finish();
    await registered;

    expect(server.owner).toBeUndefined();
    expect(tokens.value()).toBeNull();
  });

  it('registers nothing when the session ended during the permission prompt', async () => {
    const { client, account } = signedIn('alice');
    const prompt = held();
    const { push, server } = setupPush(() => prompt.pending.then(() => TOKEN));
    const registered = push.register(account, server.api(account));
    await client.signOut();
    prompt.finish();
    await registered;

    expect(server.owner).toBeUndefined();
  });

  it('keeps the new account when the old registration finishes last', async () => {
    const { account: alice, switchTo } = signedIn('alice');
    const { push, server } = setupPush();
    const request = held();
    const calls = [
      push.register(
        alice,
        server.api(alice, () => request.pending),
      ),
    ];
    await settle();
    const bob = switchTo('bob');
    calls.push(push.register(bob, server.api(bob)));
    await settle();
    request.finish();
    await Promise.all(calls);

    expect(server.owner).toBe('bob');
  });

  it('keeps the new registration when the old account unregisters late', async () => {
    const { account: alice, switchTo } = signedIn('alice');
    const { push, tokens, server } = setupPush();
    await push.register(alice, server.api(alice));
    const bob = switchTo('bob');
    await push.register(bob, server.api(bob));
    await push.unregister(alice, server.api(alice));

    expect(server.owner).toBe('bob');
    expect(tokens.value()).toBe(TOKEN);
  });

  it('registers the next account after a registration that failed', async () => {
    const { account: alice, switchTo } = signedIn('alice');
    const { push, server } = setupPush();
    const request = held();
    const offline = server.api(alice, () =>
      request.pending.then(() => Promise.reject(new Error('offline'))),
    );
    const failed = expect(push.register(alice, offline)).rejects.toThrow('offline');
    await settle();
    const bob = switchTo('bob');
    const registered = push.register(bob, server.api(bob));
    request.finish();
    await Promise.all([failed, registered]);

    expect(server.owner).toBe('bob');
  });
});

describe('the analytics identity when the client loads slowly', () => {
  function setupAnalytics() {
    const calls: string[] = [];
    const loads: (() => void)[] = [];
    const analytics = new AccountAnalytics(
      () =>
        new Promise((resolve) => {
          loads.push(() => {
            resolve({
              identify: (userId) => calls.push(`identify:${userId}`),
              reset: () => calls.push('reset'),
            });
          });
        }),
    );
    const finishLoadsNewestFirst = async (): Promise<void> => {
      await settle();
      for (let finish = loads.pop(); finish !== undefined; finish = loads.pop()) {
        finish();
        await settle();
      }
    };
    return { analytics, calls, finishLoadsNewestFirst };
  }

  it('identifies only the new account', async () => {
    const { account: alice, switchTo } = signedIn('alice');
    const { analytics, calls, finishLoadsNewestFirst } = setupAnalytics();
    const started = analytics.identify(alice);
    const switched = analytics.identify(switchTo('bob'), 'profile-bob');
    const late = analytics.reset(alice);
    await finishLoadsNewestFirst();
    await Promise.all([started, switched, late]);

    expect(calls).toEqual(['identify:profile-bob']);
  });

  it('leaves no identity after a sign-out during the load', async () => {
    const { account } = signedIn('alice');
    const { analytics, calls, finishLoadsNewestFirst } = setupAnalytics();
    const started = analytics.identify(account);
    const ended = analytics.reset(account);
    await finishLoadsNewestFirst();
    await Promise.all([started, ended]);

    expect(calls).toEqual(['reset']);
  });
});

it('identifies the store only with the account whose token read the entitlement', async () => {
  const { client, account: alice, switchTo } = signedIn('alice');
  const identified: string[] = [];
  const store: PurchasesPort = {
    identify: (subject) => {
      identified.push(subject);
      return Promise.resolve();
    },
    reset: () => Promise.resolve(),
    offerings: () => Promise.resolve({ current: null, all: {} }),
    purchase: () => Promise.resolve(),
    restore: () => Promise.resolve(),
    onCustomerUpdate: () => () => undefined,
  };
  const purchases = new PurchaseSession(store);
  const refresh = held();
  client.beforeToken = () => refresh.pending;
  const started = expect(
    purchases.start({ refreshEntitlement: async () => entitlementOf(await alice.accessToken()) }),
  ).rejects.toMatchObject({ code: 'account_changed' });
  switchTo('bob');
  refresh.finish();
  await started;

  expect(identified).toEqual([]);
});

function entitlementOf(token: string | undefined) {
  return {
    suiteSubject: `suite|${String(token)}`,
    tier: 'premium',
    features: [],
    revision: 1,
    mode: 'hub' as const,
    plansUrl: null,
    billing: null,
  };
}
