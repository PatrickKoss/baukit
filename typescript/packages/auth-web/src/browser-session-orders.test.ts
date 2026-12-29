import fc from 'fast-check';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { SessionOrders } from './test-support/session-orders.js';

const TIMEOUT_MS = 60_000;
const SHOWN_FAILURES = 5;
const SHA256_BYTES = 32;

beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(globalThis.crypto.subtle, 'digest').mockResolvedValue(new ArrayBuffer(SHA256_BYTES));
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

/** Runs every order of up to `depth` moves and returns the ones after which the tabs disagree. */
async function failingOrders(tabCount: number, depth: number, oldTab?: number): Promise<string[]> {
  const failing: string[] = [];
  const pending: string[][] = [[]];
  for (let order = pending.pop(); order !== undefined; order = pending.pop()) {
    const orders = await SessionOrders.signedIn(tabCount, oldTab === undefined ? {} : { oldTab });
    for (const move of order) await orders.take(move);
    if (order.length < depth) {
      for (const move of orders.moves().keys()) pending.push([...order, move]);
    }
    await orders.settle();
    const problems = await orders.problems();
    if (problems.length > 0) failing.push(`${order.join(', ')} => ${problems.join('; ')}`);
  }
  return failing;
}

async function checkRandomOrders(options: { readonly oldTab?: number }): Promise<void> {
  await fc.assert(
    fc.asyncProperty(fc.array(fc.nat(), { maxLength: 14 }), async (picks) => {
      const orders = await SessionOrders.signedIn(3, options);
      const order: string[] = [];
      for (const pick of picks) {
        const moves = [...orders.moves().keys()];
        const move = moves[pick % moves.length];
        if (move === undefined) break;
        order.push(move);
        await orders.take(move);
      }
      await orders.settle();
      expect(await orders.problems(), order.join(', ')).toEqual([]);
    }),
    { numRuns: 300 },
  );
}

describe('the tabs agree on the last sign-in or sign-out', () => {
  it.each([
    { tabCount: 2, depth: 4 },
    { tabCount: 3, depth: 3 },
  ])(
    'after every order of $depth moves in $tabCount tabs',
    async ({ tabCount, depth }) => {
      const failing = await failingOrders(tabCount, depth);
      expect(failing.slice(0, SHOWN_FAILURES)).toEqual([]);
    },
    TIMEOUT_MS,
  );

  it.each([
    { tabCount: 2, depth: 4, oldTab: 0 },
    { tabCount: 2, depth: 4, oldTab: 1 },
    { tabCount: 3, depth: 3, oldTab: 1 },
  ])(
    'after every order of $depth moves in $tabCount tabs, when tab $oldTab sends no numbers',
    async ({ tabCount, depth, oldTab }) => {
      const failing = await failingOrders(tabCount, depth, oldTab);
      expect(failing.slice(0, SHOWN_FAILURES)).toEqual([]);
    },
    TIMEOUT_MS,
  );

  it.each([
    'tab 2 signs out, tab 1 erases, tab 1 signs in alice, tab 2 hears tab 1, tab 2 signs in alice, tab 0 refreshes, tab 2 erases',
    'tab 1 signs in bob, tab 1 erases, tab 2 signs in alice, tab 0 hears tab 1, tab 1 refreshes, tab 0 signs in alice, tab 0 erases',
    'tab 1 refreshes, tab 2 signs in bob, tab 0 refreshes, backend answers, tab 2 hears tab 1, tab 2 signs in alice, tab 1 refreshes, tab 2 erases',
  ])('after an erasure during a refresh, when tab 1 sends no numbers: %s', async (order) => {
    const orders = await SessionOrders.signedIn(3, { oldTab: 1 });
    for (const move of order.split(', ')) await orders.take(move);
    await orders.settle();
    expect(await orders.problems()).toEqual([]);
  });

  it('after longer random orders in 3 tabs', () => checkRandomOrders({}), TIMEOUT_MS);

  it(
    'after longer random orders in 3 tabs, when one sends no numbers',
    () => checkRandomOrders({ oldTab: 1 }),
    TIMEOUT_MS,
  );
});
