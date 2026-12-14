import { describe, expect, it } from 'vitest';

import {
  PurchaseError,
  PurchaseSession,
  type CreditBalanceSnapshot,
  type EntitlementBackend,
  type PurchasesPort,
  type VerifiedEntitlement,
} from './index.js';

const ALICE = 'suite|alice';
const BOB = 'suite|bob';

const entitlement: VerifiedEntitlement = {
  suiteSubject: ALICE,
  tier: 'premium',
  features: ['app.reports'],
  revision: 4,
  mode: 'hub',
  plansUrl: 'https://hub.example.test/plans',
  billing: null,
};
const balance: CreditBalanceSnapshot = {
  suiteSubject: ALICE,
  wallet: 'alpha',
  total: 7,
  grant: { available: 2, expiresAt: null },
  packs: [{ available: 5, expiresAt: 1795392000 }],
  revision: 2,
};

function fakePort(calls: string[]): PurchasesPort {
  return {
    identify: (subject) => {
      calls.push(`identify:${subject}`);
      return Promise.resolve();
    },
    reset: () => {
      calls.push('reset');
      return Promise.resolve();
    },
    offerings: () => Promise.resolve({ current: null, all: {} }),
    purchase: () => Promise.resolve(),
    restore: () => Promise.resolve(),
    onCustomerUpdate: () => () => undefined,
  };
}

function fakeBackend(
  calls: string[],
  served: VerifiedEntitlement | null = entitlement,
): EntitlementBackend {
  return {
    refreshEntitlement: () => {
      calls.push('entitlement');
      return Promise.resolve(served);
    },
    creditBalance: () => {
      calls.push('creditBalance');
      return Promise.resolve(balance);
    },
  };
}

function backendOf(suiteSubject: string): EntitlementBackend {
  return fakeBackend([], { ...entitlement, suiteSubject });
}

describe('PurchaseSession', () => {
  it('identifies the store with the suite subject the backend serves', async () => {
    const calls: string[] = [];
    const session = new PurchaseSession(fakePort(calls));
    await session.start(fakeBackend(calls));

    expect(calls).toEqual(['entitlement', `identify:${ALICE}`]);
    expect(session.flow.getState()).toMatchObject({
      suiteSubject: ALICE,
      entitlementStatus: 'ready',
      entitlement,
    });
  });

  it('signs the store out and forgets the backend on end', async () => {
    const calls: string[] = [];
    const session = new PurchaseSession(fakePort(calls));
    const backend = fakeBackend(calls);
    await session.start(backend);
    await session.end(backend);

    expect(calls.at(-1)).toBe('reset');
    expect(session.flow.getState().suiteSubject).toBeNull();
    await expect(session.flow.refreshEntitlement()).rejects.toBeInstanceOf(PurchaseError);
  });

  it('reads entitlement and balance again only while an account is bound', async () => {
    const calls: string[] = [];
    const session = new PurchaseSession(fakePort(calls));
    await session.refresh();
    expect(calls).toEqual([]);

    await session.start(fakeBackend(calls));
    calls.length = 0;
    await session.refresh();
    expect(calls).toEqual(['entitlement', 'creditBalance']);
    expect(session.flow.getState().creditBalance).toEqual(balance);
  });

  it('refreshes an account without a credit wallet', async () => {
    const session = new PurchaseSession(fakePort([]));
    await session.start({ refreshEntitlement: () => Promise.resolve(entitlement) });
    await session.refresh();

    expect(session.flow.getState()).toMatchObject({ suiteSubject: ALICE, creditBalance: null });
  });

  it('stays signed out without a suite identity and tries again on refresh', async () => {
    const calls: string[] = [];
    const session = new PurchaseSession(fakePort(calls));
    await session.start(fakeBackend(calls, null));
    expect(calls).toEqual(['entitlement']);
    expect(session.flow.getState().suiteSubject).toBeNull();

    await session.refresh();
    expect(calls).toEqual(['entitlement', 'entitlement']);
  });
});

/** A store whose identify calls take effect when the test finishes them. */
function slowStore() {
  let user: string | null = null;
  const identified: string[] = [];
  const running: (() => void)[] = [];
  const port: PurchasesPort = {
    ...fakePort([]),
    identify: (subject) =>
      new Promise((resolve) => {
        identified.push(subject);
        running.push(() => {
          user = subject;
          resolve();
        });
      }),
    reset: () => {
      user = null;
      return Promise.resolve();
    },
  };
  return {
    port,
    identified,
    user: () => user,
    finishNewestFirst: async () => {
      await settle();
      for (let finish = running.pop(); finish !== undefined; finish = running.pop()) {
        finish();
        await settle();
      }
    },
  };
}

function slowBackend(suiteSubject: string) {
  const answers: (() => void)[] = [];
  const backend: EntitlementBackend = {
    refreshEntitlement: () =>
      new Promise((resolve) => {
        answers.push(() => {
          resolve({ ...entitlement, suiteSubject });
        });
      }),
  };
  return {
    backend,
    answer: async () => {
      for (const answer of answers.splice(0)) answer();
      await settle();
    },
  };
}

function settle(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

describe('PurchaseSession when the account changes during a start', () => {
  it('leaves the store signed out when the entitlement arrives after sign-out', async () => {
    const store = slowStore();
    const session = new PurchaseSession(store.port);
    const late = slowBackend(ALICE);
    const calls = Promise.all([session.start(late.backend), session.end(late.backend)]);
    await late.answer();
    await store.finishNewestFirst();
    await calls;

    expect(store.user()).toBeNull();
    expect(session.flow.getState().suiteSubject).toBeNull();
  });

  it('keeps the new account when the old entitlement arrives last', async () => {
    const store = slowStore();
    const session = new PurchaseSession(store.port);
    const late = slowBackend(ALICE);
    const calls = Promise.all([session.start(late.backend), session.start(backendOf(BOB))]);
    await store.finishNewestFirst();
    await late.answer();
    await store.finishNewestFirst();
    await calls;

    expect(store.user()).toBe(BOB);
    expect(session.flow.getState()).toMatchObject({
      suiteSubject: BOB,
      entitlementStatus: 'ready',
    });
  });

  it('signs the store out after an identify that was still running', async () => {
    const store = slowStore();
    const session = new PurchaseSession(store.port);
    const backend = backendOf(ALICE);
    const started = Promise.allSettled([session.start(backend)]);
    await settle();
    const ended = session.end(backend);
    await store.finishNewestFirst();
    await Promise.all([started, ended]);

    expect(store.identified).toEqual([ALICE]);
    expect(store.user()).toBeNull();
    expect(session.flow.getState().suiteSubject).toBeNull();
  });

  it('identifies the new account after an identify that was still running', async () => {
    const store = slowStore();
    const session = new PurchaseSession(store.port);
    const started = Promise.allSettled([session.start(backendOf(ALICE))]);
    await settle();
    const switched = session.start(backendOf(BOB));
    await store.finishNewestFirst();
    await Promise.all([started, switched]);

    expect(store.identified).toEqual([ALICE, BOB]);
    expect(store.user()).toBe(BOB);
    expect(session.flow.getState()).toMatchObject({
      suiteSubject: BOB,
      entitlementStatus: 'ready',
    });
  });

  it('identifies the new account after the old identify failed', async () => {
    const store = slowStore();
    const session = new PurchaseSession({
      ...store.port,
      identify: (subject) =>
        subject === ALICE
          ? Promise.reject(new PurchaseError('network'))
          : store.port.identify(subject),
    });
    await expect(session.start(backendOf(ALICE))).rejects.toMatchObject({ code: 'network' });
    const started = session.start(backendOf(BOB));
    await store.finishNewestFirst();
    await started;

    expect(store.user()).toBe(BOB);
  });

  it('identifies once when a refresh arrives during the start', async () => {
    const store = slowStore();
    const session = new PurchaseSession(store.port);
    const calls = Promise.all([session.start(backendOf(ALICE)), session.refresh()]);
    await store.finishNewestFirst();
    await calls;

    expect(store.identified).toEqual([ALICE]);
    expect(session.flow.getState().entitlementStatus).toBe('ready');
  });

  it('starts the same account again after a sign-out during the wait', async () => {
    const store = slowStore();
    const session = new PurchaseSession(store.port);
    const late = slowBackend(ALICE);
    const calls = Promise.all([
      session.start(late.backend),
      session.end(late.backend),
      session.start(backendOf(ALICE)),
    ]);
    await late.answer();
    await store.finishNewestFirst();
    await calls;

    expect(store.user()).toBe(ALICE);
    expect(session.flow.getState().entitlementStatus).toBe('ready');
  });

  it('keeps the new account when the old one ends late', async () => {
    const store = slowStore();
    const session = new PurchaseSession(store.port);
    const alice = backendOf(ALICE);
    const started = Promise.allSettled([session.start(alice)]);
    const switched = session.start(backendOf(BOB));
    await store.finishNewestFirst();
    await Promise.all([started, switched]);
    await session.end(alice);

    expect(store.user()).toBe(BOB);
    expect(session.flow.getState().suiteSubject).toBe(BOB);
  });

  it('drops the old account when the new one has no suite identity', async () => {
    const store = slowStore();
    const session = new PurchaseSession(store.port);
    const started = session.start(backendOf(ALICE));
    await store.finishNewestFirst();
    await started;
    await session.start(fakeBackend([], null));
    await settle();

    expect(store.user()).toBeNull();
    expect(session.flow.getState()).toMatchObject({ suiteSubject: null, entitlement: null });
  });
});
