import { describe, expect, it } from 'vitest';
import type { VerifiedEntitlement } from './entitlement.js';
import { PurchaseFlow } from './flow.js';
import { createNoopPurchasesPort } from './noop.js';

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

/** A backend whose reads the test answers one by one. */
function slowBackend() {
  const reads: ((entitlement: VerifiedEntitlement | null) => void)[] = [];
  const refreshEntitlement = () =>
    new Promise<VerifiedEntitlement | null>((resolve) => {
      reads.push(resolve);
    });
  return { reads, refreshEntitlement };
}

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
