import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
  PurchaseError,
  PurchaseFlow,
  type CreditBalanceSnapshot,
  type PurchasePackage,
  type PurchasesPort,
} from './index.js';

const ALICE = 'suite|alice';
const BOB = 'suite|bob';
const CAROL = 'suite|carol';
const IDENTITY_CHANGED = { code: 'identity_changed' };
const TIMEOUT = { code: 'timeout' };
const LIMIT_MS = 1_000;

const monthly: PurchasePackage = {
  id: 'monthly',
  offeringId: 'default',
  productId: 'app.monthly',
  kind: 'subscription',
  title: 'Premium',
  description: 'Monthly',
  priceLabel: '€4.99',
};
const creditPack: PurchasePackage = { ...monthly, id: 'pack', kind: 'one_time' };

const aliceCredits: CreditBalanceSnapshot = {
  suiteSubject: ALICE,
  wallet: 'alpha',
  revision: 1,
  total: 10,
  grant: { available: 10, expiresAt: null },
  packs: [],
};

interface StoreCall {
  readonly name: string;
  readonly succeed: () => void;
  readonly fail: (error: Error) => void;
}

/** A store whose calls take effect when the test finishes them, in any order it picks. */
class SlowStore implements PurchasesPort {
  user: string | null = null;
  readonly started: string[] = [];
  readonly buyers: (string | null)[] = [];
  readonly #running: StoreCall[] = [];

  identify = (subject: string): Promise<void> =>
    this.#call(`identify:${subject}`, () => {
      this.user = subject;
    });
  reset = (): Promise<void> =>
    this.#call('reset', () => {
      this.user = null;
    });
  purchase = (): Promise<void> =>
    this.#call('purchase', () => {
      this.buyers.push(this.user);
    });
  restore = (): Promise<void> => this.#call('restore', () => undefined);
  offerings = () => Promise.resolve({ current: null, all: {} });
  onCustomerUpdate = () => () => undefined;

  async finish(name: string, error?: Error): Promise<void> {
    await settle();
    const index = this.#running.findIndex((call) => call.name === name);
    const [call] = index < 0 ? [] : this.#running.splice(index, 1);
    if (call === undefined) throw new Error(`${name} does not run`);
    if (error === undefined) call.succeed();
    else call.fail(error);
    await settle();
  }

  async finishAllNewestFirst(): Promise<void> {
    await settle();
    for (let call = this.#running.pop(); call !== undefined; call = this.#running.pop()) {
      call.succeed();
      await settle();
    }
  }

  #call(name: string, effect: () => void): Promise<void> {
    this.started.push(name);
    return new Promise((resolve, reject) => {
      this.#running.push({
        name,
        succeed: () => {
          effect();
          resolve();
        },
        fail: reject,
      });
    });
  }
}

function settle(): Promise<void> {
  return vi.advanceTimersByTimeAsync(0).then(() => undefined);
}

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

function setup() {
  const store = new SlowStore();
  const flow = new PurchaseFlow({
    port: store,
    backend: {
      refreshEntitlement: () => Promise.resolve(null),
      creditBalance: () => Promise.resolve(aliceCredits),
    },
    refreshAttempts: 1,
    identityTimeoutMs: LIMIT_MS,
  });
  return { store, flow };
}

async function identified(subject: string) {
  const { store, flow } = setup();
  const identifying = flow.identify(subject);
  await store.finish(`identify:${subject}`);
  await identifying;
  return { store, flow };
}

describe('PurchaseFlow store order', () => {
  it('signs the store out after an identify that still runs', async () => {
    const { store, flow } = setup();
    const alice = expect(flow.identify(ALICE)).rejects.toMatchObject(IDENTITY_CHANGED);
    await settle();
    const signingOut = flow.signOut();

    await store.finishAllNewestFirst();
    await Promise.all([alice, signingOut]);

    expect(store.user).toBeNull();
    expect(flow.getState().suiteSubject).toBeNull();
  });

  it('leaves the store on the account that identified last', async () => {
    const { store, flow } = setup();
    const alice = expect(flow.identify(ALICE)).rejects.toMatchObject(IDENTITY_CHANGED);
    await settle();
    const bob = flow.identify(BOB);

    await store.finishAllNewestFirst();
    await Promise.all([alice, bob]);

    expect(store.user).toBe(BOB);
    expect(flow.getState().suiteSubject).toBe(BOB);
  });

  it('identifies the next account after the first identify failed', async () => {
    const { store, flow } = setup();
    const alice = expect(flow.identify(ALICE)).rejects.toMatchObject({ code: 'network' });
    await settle();
    const bob = flow.identify(BOB);
    await settle();
    expect(store.started).toEqual([`identify:${ALICE}`]);

    await store.finish(`identify:${ALICE}`, new PurchaseError('network'));
    await store.finish(`identify:${BOB}`);
    await Promise.all([alice, bob]);

    expect(store.user).toBe(BOB);
    expect(flow.getState().suiteSubject).toBe(BOB);
  });

  it('never sends a waiting identify that a newer one replaced', async () => {
    const { store, flow } = setup();
    const alice = expect(flow.identify(ALICE)).rejects.toMatchObject(IDENTITY_CHANGED);
    await settle();
    const bob = expect(flow.identify(BOB)).rejects.toMatchObject(IDENTITY_CHANGED);
    const carol = flow.identify(CAROL);

    await store.finishAllNewestFirst();
    await Promise.all([alice, bob, carol]);

    expect(store.started).toEqual([`identify:${ALICE}`, `identify:${CAROL}`]);
  });

  it('never sends a waiting identify that a sign-out replaced', async () => {
    const { store, flow } = setup();
    const alice = expect(flow.identify(ALICE)).rejects.toMatchObject(IDENTITY_CHANGED);
    await settle();
    const bob = expect(flow.identify(BOB)).rejects.toMatchObject(IDENTITY_CHANGED);
    const signingOut = flow.signOut();

    await store.finishAllNewestFirst();
    await Promise.all([alice, bob, signingOut]);

    expect(store.started).toEqual([`identify:${ALICE}`, 'reset']);
  });

  it('identifies the next account after a failed sign-out', async () => {
    const { store, flow } = await identified(ALICE);
    const signingOut = expect(flow.signOut()).rejects.toMatchObject({ code: 'network' });
    const bob = flow.identify(BOB);

    await store.finish('reset', new PurchaseError('network'));
    await store.finish(`identify:${BOB}`);
    await Promise.all([signingOut, bob]);

    expect(store.user).toBe(BOB);
  });

  it('clears the state at once while the store still works', async () => {
    const { store, flow } = await identified(ALICE);
    const purchase = expect(flow.purchase(monthly)).rejects.toMatchObject(IDENTITY_CHANGED);
    await settle();

    const signingOut = flow.signOut();

    expect(flow.getState().suiteSubject).toBeNull();
    await store.finishAllNewestFirst();
    await Promise.all([purchase, signingOut]);
  });
});

describe('PurchaseFlow purchases during an account change', () => {
  it('keeps a running purchase with the account that started it', async () => {
    const { store, flow } = await identified(ALICE);
    const purchase = expect(flow.purchase(monthly)).rejects.toMatchObject(IDENTITY_CHANGED);
    await settle();
    const bob = flow.identify(BOB);

    await store.finishAllNewestFirst();
    await Promise.all([purchase, bob]);

    expect(store.buyers).toEqual([ALICE]);
    expect(store.user).toBe(BOB);
  });

  it.each([
    ['purchase', (flow: PurchaseFlow) => flow.purchase(monthly)],
    ['restore', (flow: PurchaseFlow) => flow.restore()],
    ['purchaseCreditPack', (flow: PurchaseFlow) => flow.purchaseCreditPack(creditPack)],
  ])('never starts a %s for an account that was replaced', async (_name, sell) => {
    const { store, flow } = await identified(ALICE);
    const signingOut: Promise<void>[] = [];
    const stopWaitingForBaseline = flow.subscribe(() => {
      stopWaitingForBaseline();
      queueMicrotask(() => signingOut.push(flow.signOut()));
    });

    const sale = expect(sell(flow)).rejects.toMatchObject(IDENTITY_CHANGED);
    await store.finishAllNewestFirst();
    await Promise.all([sale, ...signingOut]);

    expect(store.started).toEqual([`identify:${ALICE}`, 'reset']);
  });

  it('refuses a purchase until the store has switched accounts', async () => {
    const { store, flow } = await identified(ALICE);
    const bob = flow.identify(BOB);

    await expect(flow.purchase(monthly)).rejects.toMatchObject({ code: 'not_identified' });
    await store.finish(`identify:${BOB}`);
    await bob;
    const purchase = flow.purchase(monthly);
    await store.finish('purchase');
    await purchase;

    expect(store.buyers).toEqual([BOB]);
  });
});

describe('PurchaseFlow with a store that does not answer', () => {
  it('rejects an identify at the limit and not before', async () => {
    const { flow } = setup();
    let failure: unknown;
    const alice = flow.identify(ALICE).catch((error: unknown) => {
      failure = error;
    });

    await vi.advanceTimersByTimeAsync(LIMIT_MS - 1);
    expect(failure).toBeUndefined();
    await vi.advanceTimersByTimeAsync(1);
    await alice;

    expect(failure).toMatchObject(TIMEOUT);
  });

  it('starts no other store call and refuses purchases while the stuck one is open', async () => {
    const { store, flow } = setup();
    const alice = expect(flow.identify(ALICE)).rejects.toMatchObject(TIMEOUT);
    await vi.advanceTimersByTimeAsync(LIMIT_MS);
    const signingOut = expect(flow.signOut()).rejects.toMatchObject(TIMEOUT);
    const bob = expect(flow.identify(BOB)).rejects.toMatchObject(TIMEOUT);
    await vi.advanceTimersByTimeAsync(LIMIT_MS);
    await Promise.all([alice, signingOut, bob]);

    expect(store.started).toEqual([`identify:${ALICE}`]);
    await expect(flow.purchase(monthly)).rejects.toMatchObject({ code: 'not_identified' });
  });

  it('goes on with the latest account when the stuck call ends late', async () => {
    const { store, flow } = setup();
    const alice = expect(flow.identify(ALICE)).rejects.toMatchObject(TIMEOUT);
    await vi.advanceTimersByTimeAsync(LIMIT_MS);
    const bob = expect(flow.identify(BOB)).rejects.toMatchObject(TIMEOUT);
    const carol = expect(flow.identify(CAROL)).rejects.toMatchObject(TIMEOUT);
    await vi.advanceTimersByTimeAsync(LIMIT_MS);
    await Promise.all([alice, bob, carol]);

    await store.finish(`identify:${ALICE}`);
    await expect(flow.purchase(monthly)).rejects.toMatchObject({ code: 'not_identified' });
    await store.finish(`identify:${CAROL}`);

    expect(store.started).toEqual([`identify:${ALICE}`, `identify:${CAROL}`]);
    expect(flow.getState()).toMatchObject({ suiteSubject: CAROL, entitlementStatus: 'ready' });
    const purchase = flow.purchase(monthly);
    await store.finish('purchase');
    await purchase;
    expect(store.buyers).toEqual([CAROL]);
  });

  it('keeps the limit away from an open purchase sheet', async () => {
    const { store, flow } = await identified(ALICE);
    const purchase = flow.purchase(monthly);
    await vi.advanceTimersByTimeAsync(LIMIT_MS * 10);
    await store.finish('purchase');

    await expect(purchase).resolves.toMatchObject({ status: 'pending' });
  });

  it('leaves no unhandled rejection when the stuck call fails late', async () => {
    const { store, flow } = setup();
    const alice = expect(flow.identify(ALICE)).rejects.toMatchObject(TIMEOUT);
    await vi.advanceTimersByTimeAsync(LIMIT_MS);
    await alice;

    await store.finish(`identify:${ALICE}`, new PurchaseError('network'));

    expect(flow.getState().suiteSubject).toBeNull();
  });
});

describe('PurchaseFlow dispose', () => {
  it('still signs the store out and leaves no unhandled rejection', async () => {
    const { store, flow } = setup();
    const alice = expect(flow.identify(ALICE)).rejects.toMatchObject({ code: 'network' });
    await settle();
    const signingOut = flow.signOut();
    flow.dispose();

    await store.finish(`identify:${ALICE}`, new PurchaseError('network'));
    await store.finish('reset');
    await Promise.all([alice, signingOut]);
    await settle();

    expect(store.user).toBeNull();
  });
});
