import { describe, expect, it } from 'vitest';

import {
  createAccountPlanBackend,
  createNoopPurchasesPort,
  PurchaseSession,
  type PurchasesPort,
} from './index.js';

const ENTITLEMENT = {
  mode: 'hub',
  suiteSubject: 'suite|alice',
  tier: 'premium',
  features: [],
  revision: 1,
  plansUrl: null,
  billing: null,
};
const BALANCE = {
  suiteSubject: 'suite|alice',
  wallet: 'alpha',
  revision: 1,
  total: 0,
  grant: { available: 0, expiresAt: null },
  packs: [],
};

/** A `fetch` that rejects without a request while the origin is held, like `@baukit/api-runtime`. */
function setup() {
  const sent: string[] = [];
  const identified: string[] = [];
  const network = { held: false, tokenRead: Promise.resolve() };
  let storeReports = (): void => undefined;
  const port: PurchasesPort = {
    ...createNoopPurchasesPort(),
    identify: (subject) => {
      identified.push(subject);
      return Promise.resolve();
    },
    reset: () => Promise.resolve(),
    onCustomerUpdate: (listener) => {
      storeReports = listener;
      return () => undefined;
    },
  };
  const backend = createAccountPlanBackend({
    baseUrl: '',
    fetch: async (path, { passNetworkHold }) => {
      await network.tokenRead;
      if (network.held && passNetworkHold !== true) {
        throw Object.assign(new Error('held'), { kind: 'unavailable' });
      }
      sent.push(path);
      return Response.json(path === '/me/credits' ? BALANCE : ENTITLEMENT);
    },
  });
  const session = new PurchaseSession(port);
  const customerUpdate = (): void => {
    storeReports();
  };
  return { sent, identified, network, session, backend, customerUpdate };
}

describe('PurchaseSession.refresh while network failures hold the origin', () => {
  it('sends both reads for a press and none for an automatic refresh', async () => {
    const { sent, network, session, backend, customerUpdate } = setup();
    await session.start(backend);
    sent.length = 0;
    network.held = true;

    await expect(session.refresh()).rejects.toThrow('held');
    customerUpdate();
    await Promise.resolve();
    expect(sent).toEqual([]);

    await session.refresh({ passNetworkHold: true });
    expect(sent).toEqual(['/me/entitlement', '/me/credits']);
  });

  it('repeats a failed start for a press', async () => {
    const { sent, network, session, backend } = setup();
    network.held = true;
    await expect(session.start(backend)).rejects.toThrow('held');
    await expect(session.refresh()).rejects.toThrow('held');
    expect(sent).toEqual([]);

    await session.refresh({ passNetworkHold: true });
    expect(sent).toEqual(['/me/entitlement']);
    expect(session.flow.getState()).toMatchObject({ suiteSubject: 'suite|alice' });
  });
  it('sends one request for the presses during an automatic start', async () => {
    const { sent, identified, network, session, backend } = setup();
    network.held = true;
    const reads = [Promise.withResolvers<undefined>(), Promise.withResolvers<undefined>()] as const;

    network.tokenRead = reads[0].promise;
    const unpressed = Promise.allSettled([session.start(backend), session.refresh()]);
    reads[0].resolve(undefined);
    expect((await unpressed).map(({ status }) => status)).toEqual(['rejected', 'rejected']);
    expect(sent).toEqual([]);

    network.tokenRead = reads[1].promise;
    const press = { passNetworkHold: true };
    const calls = [session.start(backend), session.refresh(press), session.refresh(press)];
    reads[1].resolve(undefined);
    await Promise.all(calls);
    expect(sent).toEqual(['/me/entitlement']);
    expect(identified).toEqual(['suite|alice']);
  });
});
