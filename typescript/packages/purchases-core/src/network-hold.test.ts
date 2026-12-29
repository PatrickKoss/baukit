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
  const network = { held: false };
  let storeReports = (): void => undefined;
  const port: PurchasesPort = {
    ...createNoopPurchasesPort(),
    identify: () => Promise.resolve(),
    reset: () => Promise.resolve(),
    onCustomerUpdate: (listener) => {
      storeReports = listener;
      return () => undefined;
    },
  };
  const backend = createAccountPlanBackend({
    baseUrl: '',
    fetch: (path, { passNetworkHold }) => {
      if (network.held && passNetworkHold !== true) return Promise.reject(new Error('held'));
      sent.push(path);
      return Promise.resolve(Response.json(path === '/me/credits' ? BALANCE : ENTITLEMENT));
    },
  });
  const session = new PurchaseSession(port);
  const customerUpdate = (): void => {
    storeReports();
  };
  return { sent, network, session, backend, customerUpdate };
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
});
