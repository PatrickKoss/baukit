import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const blockedFunction = vi.fn(function () {
  throw new EvalError("Refused to evaluate a string as JavaScript because of 'script-src'");
});

const envelope = {
  eventId: 'evt-1',
  type: 'orders.order.placed',
  userId: 'user-1',
  occurredAt: '2026-01-01T12:00:00Z',
  sourceApp: 'orders',
  schemaVersion: 1,
  payload: { orderId: 'o-1' },
};

describe("a page whose CSP has no 'unsafe-eval'", () => {
  beforeEach(() => {
    blockedFunction.mockClear();
    vi.stubGlobal('Function', blockedFunction);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('loads the package and parses without the Function constructor', async () => {
    const { EventEnvelopeSchema, IngestOutcomeSchema } = await import('./index.js');

    expect(EventEnvelopeSchema.safeParse(envelope).success).toBe(true);
    expect(EventEnvelopeSchema.safeParse({ ...envelope, extra: true }).success).toBe(false);
    expect(IngestOutcomeSchema.safeParse({ outcome: 'granted', ledgerEntryId: null }).success).toBe(
      true,
    );
    expect(blockedFunction).not.toHaveBeenCalled();
  });

  it.each([undefined, false, true])(
    "keeps the product's own jitless setting of %s",
    async (jitless) => {
      const { z } = await import('zod');
      z.config({ jitless });
      vi.resetModules();

      await import('./index.js');

      expect(z.config().jitless).toBe(jitless);
    },
  );
});
