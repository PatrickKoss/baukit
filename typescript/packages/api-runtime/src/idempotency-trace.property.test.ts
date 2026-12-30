import {
  traceSinkFromEnv,
  TraceRun,
  type TraceMap,
  type TraceSink,
} from '@baukit/trace-validation';
import fc from 'fast-check';
import { describe, expect, it } from 'vitest';

import {
  createIdempotencyKeyStore,
  isIdempotencyKeyExpired,
  sendIdempotentMutation,
  type IdempotencyKeyStore,
  type MutationAttemptOutcome,
  type StoredIdempotencyKey,
} from './idempotency.js';
import { ApiError, NetworkError } from './index.js';

const TTL_MS = 1_000;
const FASTEST_STORAGE_TURNS = 1;
const PAYLOAD = { account: 'account-a', operation: 'createNote', body: { title: 'standup' } };
const HEARD = {
  committed: 'ok',
  'not-committed': 'rejected',
  'key-refused': 'expired',
} as const;

type Fate = 'answered' | 'answer lost' | 'arrives late' | 'never arrives' | 'rejected';
type Receipt = 'answer' | 'refusal';

interface SendStep {
  readonly kind: 'send';
  readonly tab: 0 | 1;
  readonly fate: Fate;
  readonly answerAfter: number;
}

type Step = (SendStep | { readonly kind: 'expire' | 'clear answers' }) & {
  readonly pause: number;
};

interface Tab {
  readonly name: string;
  readonly keys: IdempotencyKeyStore;
  intent: number;
  isBusy: boolean;
}

const turns = fc.nat({ max: 6 });

const sendStep = fc.record({
  kind: fc.constant('send' as const),
  tab: fc.constantFrom(0 as const, 1 as const),
  fate: fc.constantFrom<Fate[]>(
    'answered',
    'answer lost',
    'arrives late',
    'never arrives',
    'rejected',
  ),
  answerAfter: turns,
  pause: turns,
});

const timeStep = fc.record({
  kind: fc.constantFrom('expire' as const, 'clear answers' as const),
  pause: turns,
});

const step: fc.Arbitrary<Step> = fc.oneof(
  { weight: 4, arbitrary: sendStep },
  { weight: 1, arbitrary: timeStep },
);

function nextTurn(): Promise<void> {
  return new Promise((resolve) => {
    setImmediate(resolve);
  });
}

async function yieldTurns(count: number): Promise<void> {
  for (let turn = 0; turn < count; turn += 1) await nextTurn();
}

function apiError(status: number, code: string): ApiError {
  return new ApiError(
    { error: { code, message: 'failed', requestId: 'req-1', details: {} } },
    status,
  );
}

function isExpectedFailure(error: unknown): boolean {
  return (
    error instanceof NetworkError || error instanceof ApiError || isIdempotencyKeyExpired(error)
  );
}

/** Two tabs on one slow storage and a server that keeps receipts. The clock moves by whole `ttlMs`. */
class Browser {
  readonly effects = new Map<string, number>();
  readonly #sink: TraceSink;
  readonly #delays: readonly number[];
  readonly #saved = new Map<string, StoredIdempotencyKey>();
  readonly #receipts = new Map<number, Receipt>();
  readonly #background: Promise<void>[] = [];
  readonly #tabs: readonly [Tab, Tab];
  #storageCalls = 0;
  #now = 0;
  #minted = 0;
  #expired = 0;
  #sends = 0;

  constructor(sink: TraceSink, delays: readonly number[]) {
    this.#sink = sink;
    this.#delays = delays;
    this.#tabs = [this.#openTab('t0'), this.#openTab('t1')];
  }

  async run(steps: readonly Step[]): Promise<void> {
    for (const next of steps) {
      if (next.kind === 'send') this.#background.push(this.#send(this.#tabs[next.tab], next));
      else if (next.kind === 'expire') await this.#expireKeys();
      else this.#clearAnswers();
      await yieldTurns(next.pause);
    }
    while (this.#background.length > 0) await this.#background.shift();
  }

  #emit(node: string, event: string, args: TraceMap, state: TraceMap = {}): void {
    this.#sink.emit({ model: 'IdempotencyLifecycle', node, event, args, state });
  }

  #openTab(name: string): Tab {
    const keys = createIdempotencyKeyStore({
      ttlMs: TTL_MS,
      now: () => this.#now,
      keyFactory: () => {
        this.#minted += 1;
        this.#emit(name, 'Mint', { key: this.#minted, tab: name });
        return String(this.#minted);
      },
      storage: {
        get: async (slot) => {
          await this.#storageDelay();
          return this.#saved.get(slot) ?? null;
        },
        set: async (slot, value) => {
          await this.#storageDelay();
          this.#saved.set(slot, value);
        },
        delete: async (slot) => {
          await this.#storageDelay();
          this.#saved.delete(slot);
        },
      },
    });
    return { name, keys, intent: 1, isBusy: false };
  }

  #storageDelay(): Promise<void> {
    this.#storageCalls += 1;
    const extraTurns = this.#delays[this.#storageCalls % this.#delays.length] ?? 0;
    return yieldTurns(FASTEST_STORAGE_TURNS + extraTurns);
  }

  /** A tab asks for a key or hears an answer, one after the other. */
  async #occupy(tab: Tab): Promise<void> {
    while (tab.isBusy) await nextTurn();
    tab.isBusy = true;
  }

  async #send(tab: Tab, { fate, answerAfter }: SendStep): Promise<void> {
    await this.#occupy(tab);
    let send = 0;
    const settle = (outcome: MutationAttemptOutcome, intent: number) => {
      this.#emitOutcome(tab, send, intent, outcome);
      tab.isBusy = false;
    };
    const { intent } = tab;
    const keys: IdempotencyKeyStore = {
      ...tab.keys,
      settle: (payload, key, outcome) => {
        settle(outcome, intent);
        return tab.keys.settle(payload, key, outcome);
      },
    };
    try {
      await sendIdempotentMutation(keys, PAYLOAD, async (text) => {
        const key = Number(text);
        this.#sends += 1;
        send = this.#sends;
        this.#emit(tab.name, 'Send', { intent, key, send, tab: tab.name });
        tab.isBusy = false;
        await yieldTurns(answerAfter);
        try {
          this.#travel(send, key, `${tab.name}-${String(intent)}`, fate);
        } finally {
          await this.#occupy(tab);
        }
      });
    } catch (error) {
      if (!isExpectedFailure(error)) throw error;
      if (send === 0) {
        this.#emit(tab.name, 'Warn', { tab: tab.name });
        tab.intent += 1;
        tab.isBusy = false;
      }
    }
  }

  #emitOutcome(tab: Tab, send: number, intent: number, outcome: MutationAttemptOutcome): void {
    if (outcome === 'possibly-committed') {
      this.#emit(tab.name, 'GiveUp', { send });
      return;
    }
    if (outcome !== 'not-committed' && tab.intent === intent) tab.intent += 1;
    this.#emit(tab.name, 'Hear', { answer: HEARD[outcome], send }, { intent: tab.intent });
  }

  #travel(send: number, key: number, write: string, fate: Fate): void {
    if (fate === 'rejected') {
      this.#emit('server', 'Reject', { send });
      throw apiError(401, 'unauthorized');
    }
    if (fate === 'arrives late') {
      this.#background.push(
        yieldTurns(5).then(() => {
          this.#arrive(send, key, write);
        }),
      );
    } else if (fate === 'never arrives') {
      this.#emit('server', 'Lose', { send });
    } else {
      const receipt = this.#arrive(send, key, write);
      if (fate === 'answered' && receipt === 'refusal') {
        throw apiError(409, 'idempotency_key_expired');
      }
    }
    if (fate !== 'answered') throw new NetworkError('offline', 'req-1', null);
  }

  #arrive(send: number, key: number, write: string): Receipt {
    const stored = this.#receipts.get(key);
    const receipt = stored ?? 'answer';
    if (stored === undefined) {
      this.#receipts.set(key, receipt);
      this.effects.set(write, (this.effects.get(write) ?? 0) + 1);
    }
    const known = receipt === 'answer' ? 'Replay' : 'Refuse';
    this.#emit('server', stored === undefined ? 'Commit' : known, { send }, { receipt });
    return receipt;
  }

  async #expireKeys(): Promise<void> {
    while (this.#tabs.some((tab) => tab.isBusy)) await nextTurn();
    this.#now += TTL_MS;
    while (this.#expired < this.#minted) {
      this.#expired += 1;
      this.#emit('clock', 'Expire', { key: this.#expired });
    }
  }

  #clearAnswers(): void {
    for (const [key, receipt] of this.#receipts) {
      if (receipt === 'refusal') continue;
      this.#receipts.set(key, 'refusal');
      this.#emit('server', 'ClearAnswer', { key }, { receipt: 'refusal' });
    }
  }
}

describe('the life of an idempotency key', () => {
  it('gives each write one effect while keys run out and the server clears its answers', async () => {
    let run = 0;
    await fc.assert(
      fc.asyncProperty(
        fc.array(step, { minLength: 6, maxLength: 20, size: 'max' }),
        fc.array(fc.nat({ max: 3 }), { minLength: 1, maxLength: 6 }),
        async (steps, delays) => {
          run += 1;
          const browser = new Browser(
            traceSinkFromEnv(new TraceRun('idempotency_keys', run)),
            delays,
          );
          await browser.run(steps);

          expect([...browser.effects.values()].filter((count) => count > 1)).toEqual([]);
        },
      ),
      { numRuns: 60 },
    );
  });
});
