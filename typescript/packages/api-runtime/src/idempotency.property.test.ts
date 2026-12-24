import fc from 'fast-check';
import { describe, expect, it } from 'vitest';

import {
  createIdempotencyKeyStore,
  sendIdempotentMutation,
  type IdempotencyKeyStorage,
  type IdempotencyKeyStore,
  type StoredIdempotencyKey,
} from './idempotency.js';
import { ApiError, NetworkError } from './index.js';

type Answer = 'commit' | 'commit and lose' | 'lose' | 'refuse';

interface Step {
  readonly tab: 0 | 1;
  readonly answer: Answer;
  readonly answerAfter: number;
  readonly pause: number;
}

const PAYLOAD = { account: 'account-a', operation: 'createNote', body: { title: 'standup' } };

const step: fc.Arbitrary<Step> = fc.record({
  tab: fc.constantFrom(0, 1),
  answer: fc.constantFrom('commit', 'commit and lose', 'lose', 'refuse'),
  answerAfter: fc.nat({ max: 40 }),
  pause: fc.nat({ max: 40 }),
});

async function yieldTurns(count: number): Promise<void> {
  for (let turn = 0; turn < count; turn += 1) await Promise.resolve();
}

function slowStorage(delays: readonly number[]): IdempotencyKeyStorage {
  const saved = new Map<string, StoredIdempotencyKey>();
  let calls = 0;
  const delay = () => {
    calls += 1;
    return yieldTurns(delays[calls % delays.length] ?? 0);
  };
  return {
    get: async (slot) => {
      await delay();
      return saved.get(slot) ?? null;
    },
    set: async (slot, value) => {
      await delay();
      saved.set(slot, value);
    },
    delete: async (slot) => {
      await delay();
      saved.delete(slot);
    },
  };
}

/** A server that stores effect and receipt together and keeps no trace of a refusal. */
class ReceiptServer {
  readonly receipts = new Set<string>();
  readonly effectsByIntent = new Map<string, number>();

  answer(key: string, intent: string, answer: Answer): void {
    if (answer === 'refuse') throw refusal();
    if (answer !== 'lose' && !this.receipts.has(key)) {
      this.receipts.add(key);
      this.effectsByIntent.set(intent, (this.effectsByIntent.get(intent) ?? 0) + 1);
    }
    if (answer !== 'commit') throw new NetworkError('offline', 'req-1', null);
  }
}

function refusal(): ApiError {
  return new ApiError(
    { error: { code: 'unauthorized', message: 'failed', requestId: 'req-1', details: {} } },
    401,
  );
}

function openTabs(delays: readonly number[]) {
  const storage = slowStorage(delays);
  let minted = 0;
  const keyFactory = () => {
    minted += 1;
    return `key-${String(minted)}`;
  };
  return [0, 1].map((id) => ({
    id,
    intents: 0,
    used: new Set<string>(),
    keys: createIdempotencyKeyStore({ ttlMs: 60_000, now: () => 0, keyFactory, storage }),
  }));
}

type Tab = ReturnType<typeof openTabs>[number];

class Run {
  readonly server = new ReceiptServer();
  readonly swallowed: string[] = [];
  private readonly knownCommitted = new Set<string>();

  /** The user repeats an intent until a send of it succeeds. The next send is a new intent. */
  async send(tab: Tab, { answer, answerAfter }: Step): Promise<void> {
    const attempt = tab.intents;
    const intent = `tab-${String(tab.id)}-intent-${String(attempt)}`;
    const committedBefore = new Set(this.knownCommitted);
    const keys: IdempotencyKeyStore = {
      ...tab.keys,
      settle: async (settled, key, outcome) => {
        if (outcome === 'committed' && tab.intents === attempt) tab.intents += 1;
        await tab.keys.settle(settled, key, outcome);
        if (outcome === 'committed') this.knownCommitted.add(key);
      },
    };
    try {
      await sendIdempotentMutation(keys, PAYLOAD, async (key) => {
        if (committedBefore.has(key) && !tab.used.has(key)) this.swallowed.push(intent);
        tab.used.add(key);
        await yieldTurns(answerAfter);
        this.server.answer(key, intent, answer);
      });
    } catch (error) {
      if (!(error instanceof NetworkError) && !(error instanceof ApiError)) throw error;
    }
  }
}

describe('idempotency keys of two tabs on one storage', () => {
  it('give each intent one effect and never answer a new intent with an old receipt', async () => {
    await fc.assert(
      fc.asyncProperty(
        fc.array(step, { minLength: 2, maxLength: 12 }),
        fc.array(fc.nat({ max: 12 }), { minLength: 1, maxLength: 8 }),
        async (steps, delays) => {
          const run = new Run();
          const tabs = openTabs(delays);
          const sends: Promise<void>[] = [];
          for (const next of steps) {
            const tab = tabs[next.tab];
            if (tab !== undefined) sends.push(run.send(tab, next));
            await yieldTurns(next.pause);
          }
          await Promise.all(sends);

          expect([...run.server.effectsByIntent.values()].filter((count) => count > 1)).toEqual([]);
          expect(run.swallowed).toEqual([]);
        },
      ),
      { numRuns: 500 },
    );
  });
});
