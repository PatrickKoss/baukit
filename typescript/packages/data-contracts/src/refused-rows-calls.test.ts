import { describe, expect, it } from 'vitest';

import type { ReentrantStorageTransaction, StoredRecord } from './contracts.js';
import { InMemoryStore } from './memory.js';
import { applyPulledRows, type PulledRow, RowRefusedError } from './refused-rows.js';

const ROWS: readonly PulledRow[] = ['a', 'b', 'c', 'd'].map((id, index) => ({
  type: 'note',
  id,
  revision: index + 1,
  content: { id },
}));

interface Calls {
  readonly attempts: number;
  readonly applied: readonly string[];
  readonly refusedRowCalls: readonly string[];
}

async function pull(
  store: InMemoryStore<StoredRecord>,
  rows: readonly PulledRow[],
  failure: (id: string) => Error | undefined = () => undefined,
): Promise<Calls> {
  let attempts = 0;
  const applied: string[] = [];
  const refusedRowCalls: string[] = [];
  const applyRow = async (
    { records }: ReentrantStorageTransaction<StoredRecord>,
    { id }: PulledRow,
  ): Promise<void> => {
    applied.push(id);
    const error = failure(id);
    if (error !== undefined) throw error;
    await records.put({ id });
  };
  await store.withTransaction((transaction) =>
    applyPulledRows({
      transaction: {
        attempt: <TResult>(
          work: (context: ReentrantStorageTransaction<StoredRecord>) => TResult | Promise<TResult>,
        ) => {
          attempts += 1;
          return transaction.attempt(work);
        },
        refusedRows: new Proxy(transaction.refusedRows, {
          get: (target, property) => {
            refusedRowCalls.push(String(property));
            const value: unknown = Reflect.get(target, property);
            return typeof value === 'function' ? (value.bind(target) as unknown) : value;
          },
        }),
      },
      rows,
      pullCompleted: true,
      appVersion: '1.0.0',
      applyRow,
    }),
  );
  return { attempts, applied, refusedRowCalls };
}

const refuse = (refused: string) => (id: string) =>
  id === refused ? new RowRefusedError('invalid') : undefined;

describe('the storage calls of applyPulledRows', () => {
  it('needs one attempt and one read of the kept rows for a page without a refused row', async () => {
    const store = new InMemoryStore<StoredRecord>();
    expect(await pull(store, ROWS)).toEqual({
      attempts: 1,
      applied: ['a', 'b', 'c', 'd'],
      refusedRowCalls: ['list'],
    });
  });

  it('goes row by row only when the app refuses one', async () => {
    const store = new InMemoryStore<StoredRecord>();
    const { attempts, applied } = await pull(store, ROWS, refuse('c'));
    expect(applied.slice(0, 3)).toEqual(['a', 'b', 'c']);
    expect(applied.slice(3, 7)).toEqual(['a', 'b', 'c', 'd']);
    expect(attempts).toBeGreaterThan(ROWS.length);
    expect((await store.records.list()).items.map(({ id }) => id)).toEqual(['a', 'b', 'd']);
    expect(await store.refusedRows.list()).toMatchObject([{ id: 'c', refusal: 'invalid' }]);
  });

  it('does not write a kept row again that did not change', async () => {
    const store = new InMemoryStore<StoredRecord>();
    await pull(store, ROWS, refuse('c'));
    expect((await pull(store, [])).refusedRowCalls).toEqual(['list']);
  });

  it('rejects at a storage failure without a second try of the page', async () => {
    const store = new InMemoryStore<StoredRecord>();
    const applied: string[] = [];
    const broken = new Error('disk');
    const failure = (id: string): Error | undefined => {
      applied.push(id);
      return id === 'b' ? broken : undefined;
    };
    await expect(pull(store, ROWS, failure)).rejects.toBe(broken);
    expect(applied).toEqual(['a', 'b']);
    expect((await store.records.list()).items).toEqual([]);
  });
});
