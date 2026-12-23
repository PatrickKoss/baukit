import type { ReentrantStorageTransaction } from '@baukit/data-contracts';
import type { ContractTestRecord } from '@baukit/data-contracts/vitest';
import { Dexie } from 'dexie';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { type DexieStore, openDexieStore } from './index.js';

const INSIDE: ContractTestRecord = { id: 'inside', label: 'inside', payload: 1 };
const OUTSIDE: ContractTestRecord = { id: 'outside', label: 'outside', payload: 2 };
const READS_WHILE_OPEN = 1_000;

type Context = ReentrantStorageTransaction<ContractTestRecord>;

let store: DexieStore<ContractTestRecord>;

beforeEach(async () => {
  store = await openDexieStore<ContractTestRecord>(`baukit-zone-${crypto.randomUUID()}`);
});

afterEach(() => store.close());

function nextTask(): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, 0);
  });
}

interface OpenTransaction {
  readonly context: Context;
  readonly insideCall: Promise<unknown>;
  readonly ended: Promise<unknown>;
  readonly finish: () => void;
}

async function openTransaction(end: () => void): Promise<OpenTransaction> {
  let finished = false;
  const opened: Pick<OpenTransaction, 'context' | 'insideCall'>[] = [];
  const ended = store
    .withTransaction(async (context) => {
      opened.push({ context, insideCall: context.records.put(INSIDE) });
      for (let reads = 0; reads < READS_WHILE_OPEN && !finished; reads += 1) {
        await context.records.get(INSIDE.id);
      }
      end();
    })
    .catch((cause: unknown) => cause);
  for (;;) {
    await nextTask();
    const [open] = opened;
    if (open !== undefined) {
      return {
        ...open,
        ended,
        finish: () => {
          finished = true;
        },
      };
    }
  }
}

const rollBack = (): void => {
  throw new Error('deliberate rollback');
};

async function storedIds(): Promise<string[]> {
  await nextTask();
  return (await store.records.list()).items.map(({ id }) => id);
}

describe("a transaction context outside Dexie's promise zone", () => {
  const REFUSED = { code: 'storage_closed', cause: { name: 'TransactionInactiveError' } };

  it('refuses calls from a task of its own and lets the transaction commit', async () => {
    const transaction = await openTransaction(() => undefined);
    expect(Dexie.currentTransaction).toBeNull();

    await expect(transaction.context.records.put(OUTSIDE)).rejects.toMatchObject(REFUSED);
    await nextTask();
    await expect(transaction.context.records.get(INSIDE.id)).rejects.toMatchObject(REFUSED);
    await nextTask();
    await expect(transaction.context.keyValues.clearPrefix('')).rejects.toMatchObject(REFUSED);
    transaction.finish();

    await expect(transaction.ended).resolves.toBeUndefined();
    await expect(storedIds()).resolves.toEqual([INSIDE.id]);
  });

  it('stores nothing of a refused call when the transaction rolls back', async () => {
    const transaction = await openTransaction(rollBack);

    await expect(transaction.context.records.put(OUTSIDE)).rejects.toMatchObject(REFUSED);
    transaction.finish();

    await expect(transaction.ended).resolves.toMatchObject({ message: 'deliberate rollback' });
    await expect(storedIds()).resolves.toEqual([]);
  });
});

describe('root calls after awaiting a call of a transaction', () => {
  it('stay independent of a transaction that is still open', async () => {
    const transaction = await openTransaction(rollBack);

    await transaction.insideCall;
    const write = store.records.put(OUTSIDE);
    transaction.finish();
    await write;
    await transaction.ended;

    await expect(storedIds()).resolves.toEqual([OUTSIDE.id]);
  });

  it('reject a callback that waits for one', async () => {
    await expect(
      store.withTransaction(async (context) => {
        await context.records.put(INSIDE);
        await store.records.put(OUTSIDE);
        await context.records.delete(INSIDE.id);
      }),
    ).rejects.toMatchObject({ code: 'storage_closed' });

    await expect(storedIds()).resolves.toEqual([INSIDE.id, OUTSIDE.id]);
  });
});
