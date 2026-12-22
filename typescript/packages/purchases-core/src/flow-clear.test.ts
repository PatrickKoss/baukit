import { describe, expect, it, vi } from 'vitest';
import type { VerifiedEntitlement } from './entitlement.js';
import { PurchaseFlow } from './flow.js';
import { createNoopPurchasesPort } from './noop.js';
import type { PurchasePackage, PurchasesPort } from './port.js';

const SUBJECT = 'suite:alice';
const paid: VerifiedEntitlement = {
  mode: 'hub',
  suiteSubject: SUBJECT,
  tier: 'premium',
  features: ['export'],
  revision: 4,
  plansUrl: null,
  billing: null,
};

const OTHER = 'suite:bob';

/** A backend whose reads the test answers one by one. */
function slowBackend() {
  const reads: ((entitlement: VerifiedEntitlement | null) => void)[] = [];
  const refreshEntitlement = () =>
    new Promise<VerifiedEntitlement | null>((resolve) => {
      reads.push(resolve);
    });
  return { reads, refreshEntitlement };
}

const store: PurchasesPort = { ...createNoopPurchasesPort(), purchase: () => Promise.resolve() };
const monthly: PurchasePackage = {
  id: 'monthly',
  offeringId: 'default',
  productId: 'app.monthly',
  kind: 'subscription',
  title: 'Premium',
  description: 'Monthly',
  priceLabel: '€4.99',
};

describe('a refresh without a plan', () => {
  it('drops the grant held from an earlier answer', async () => {
    let answer: VerifiedEntitlement | null = paid;
    const flow = new PurchaseFlow({
      port: createNoopPurchasesPort(),
      backend: { refreshEntitlement: () => Promise.resolve(answer) },
    });
    await flow.identify(SUBJECT);
    await flow.refreshEntitlement();
    answer = null;
    await expect(flow.refreshEntitlement()).resolves.toBeNull();
    expect(flow.getState().entitlement).toBeNull();
  });

  it('keeps the grant of a newer read when an older read answers after it', async () => {
    const { reads, refreshEntitlement } = slowBackend();
    const flow = new PurchaseFlow({
      port: createNoopPurchasesPort(),
      backend: { refreshEntitlement },
    });
    await flow.identify(SUBJECT);
    const older = flow.refreshEntitlement();
    const newer = flow.refreshEntitlement();

    reads[1]?.(paid);
    await newer;
    reads[0]?.(null);

    await expect(older).resolves.toEqual(paid);
    expect(flow.getState().entitlement).toEqual(paid);
  });

  it('stays without a plan when an older read with one answers after it', async () => {
    const { reads, refreshEntitlement } = slowBackend();
    const flow = new PurchaseFlow({
      port: createNoopPurchasesPort(),
      backend: { refreshEntitlement },
    });
    await flow.identify(SUBJECT);
    const older = flow.refreshEntitlement();
    const newer = flow.refreshEntitlement();

    reads[1]?.(null);
    await newer;
    reads[0]?.(paid);

    await expect(older).resolves.toBeNull();
    expect(flow.getState().entitlement).toBeNull();
  });
});

describe('a purchase of the account before', () => {
  it('does not refuse a purchase of the next account while it waits for the backend', async () => {
    const wakeUps: (() => void)[] = [];
    let subject = SUBJECT;
    let revision = 1;
    const flow = new PurchaseFlow({
      port: store,
      backend: {
        refreshEntitlement: () => Promise.resolve({ ...paid, suiteSubject: subject, revision }),
      },
      sleep: () =>
        new Promise((resolve) => {
          wakeUps.push(resolve);
        }),
    });
    await flow.identify(SUBJECT);
    const before = flow.purchase(monthly);
    await vi.waitFor(() => {
      expect(wakeUps).toHaveLength(1);
    });
    const refused = expect(before).rejects.toMatchObject({ code: 'identity_changed' });

    subject = OTHER;
    await flow.identify(OTHER);
    const next = flow.purchase(monthly);
    await vi.waitFor(() => {
      expect(wakeUps).toHaveLength(2);
    });
    wakeUps[0]?.();
    await refused;
    await expect(flow.purchase(monthly)).rejects.toMatchObject({ code: 'busy' });
    revision = 2;
    wakeUps[1]?.();

    await expect(next).resolves.toMatchObject({ status: 'granted' });
  });
});
