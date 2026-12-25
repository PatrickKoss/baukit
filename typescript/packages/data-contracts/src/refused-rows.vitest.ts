import { describe, expect, it } from 'vitest';

import type { ContractStoreFactory, ContractTestRecord } from './contract-records.vitest.js';
import { RECORDS } from './contract-records.vitest.js';
import type { ReentrantStorageTransaction, TransactionalStorageStore } from './contracts.js';
import type { RefusedRow } from './refused-rows.js';

type MakeStore = ContractStoreFactory<TransactionalStorageStore<ContractTestRecord>>;
type Context = ReentrantStorageTransaction<ContractTestRecord>;

export const REFUSED: RefusedRow = {
  type: 'note',
  id: 'a',
  revision: 7,
  content: { text: 'kept', tags: [1, null] },
  refusal: 'invalid',
  refusedAt: 1_000,
  appVersion: '1.0.0',
};

async function writeEverywhere(context: Context): Promise<void> {
  await context.keyValues.set('kept', 'after');
  await context.keyValues.clearPrefix('cleared:');
  await context.records.delete(RECORDS.first.id);
  await context.records.put(RECORDS.second);
  await context.schemaMetadata.setSchemaMeta({ name: 'contract', version: 2 });
  await context.refusedRows.put({ ...REFUSED, revision: 8 });
}

async function readEverywhere(store: TransactionalStorageStore<ContractTestRecord>) {
  return {
    kept: await store.keyValues.get('kept'),
    cleared: await store.keyValues.get('cleared:a'),
    records: (await store.records.list()).items,
    schema: await store.schemaMetadata.getSchemaMeta(),
    refused: await store.refusedRows.list(),
  };
}

async function seed(store: TransactionalStorageStore<ContractTestRecord>): Promise<void> {
  await store.keyValues.set('kept', 'before');
  await store.keyValues.set('cleared:a', 1);
  await store.records.put(RECORDS.first);
  await store.schemaMetadata.setSchemaMeta({ name: 'contract', version: 1 });
  await store.refusedRows.put(REFUSED);
}

/** Registers the store of refused rows and `attempt`, which undoes the writes of one row. */
export function describeRefusedRowContract(makeStore: MakeStore): void {
  describe('RefusedRowStore contract', () => {
    describeStoreCases(makeStore);
  });
  describe('attempt contract', () => {
    describeAttemptCases(makeStore);
    describeNestedAttemptCases(makeStore);
  });
}

function describeStoreCases(makeStore: MakeStore): void {
  it('keeps one row per type and ID', async () => {
    const { refusedRows } = await makeStore();
    const otherType = { ...REFUSED, type: 'tag' };
    await refusedRows.put(REFUSED);
    await refusedRows.put(otherType);
    await refusedRows.put({ ...REFUSED, revision: 9 });

    expect(await refusedRows.get('note', 'a')).toEqual({ ...REFUSED, revision: 9 });
    expect(await refusedRows.get('note', 'missing')).toBeUndefined();
    expect(await refusedRows.list()).toHaveLength(2);

    await refusedRows.delete('note', 'a');
    await refusedRows.delete('note', 'missing');
    expect(await refusedRows.list()).toEqual([otherType]);
    await refusedRows.clear();
    expect(await refusedRows.list()).toEqual([]);
  });

  it('rolls refused rows back with their transaction', async () => {
    const store = await makeStore();
    await expect(
      store.withTransaction(async ({ refusedRows }) => {
        await refusedRows.put(REFUSED);
        throw new Error('deliberate rollback');
      }),
    ).rejects.toThrow('deliberate rollback');
    expect(await store.refusedRows.list()).toEqual([]);
  });

  it('refuses calls after close', async () => {
    const store = await makeStore();
    await store.close();
    await expect(store.refusedRows.list()).rejects.toMatchObject({ code: 'storage_closed' });
  });
}

function describeAttemptCases(makeStore: MakeStore): void {
  it('undoes the writes of a rejected attempt and commits the others', async () => {
    const store = await makeStore();
    await seed(store);
    const before = await readEverywhere(store);

    await store.withTransaction(async (transaction) => {
      await transaction.keyValues.set('first', 1);
      await expect(
        transaction.attempt(async (context) => {
          await writeEverywhere(context);
          throw new Error('refused');
        }),
      ).rejects.toThrow('refused');
      await transaction.keyValues.set('second', (await transaction.keyValues.get('kept')) ?? null);
    });

    expect(await readEverywhere(store)).toEqual(before);
    expect(await store.keyValues.get('first')).toBe(1);
    expect(await store.keyValues.get('second')).toBe('before');
  });

  it('keeps the writes and the result of an attempt that resolves', async () => {
    const store = await makeStore();
    await seed(store);
    const result = await store.withTransaction((transaction) =>
      transaction.attempt(async (context) => {
        await writeEverywhere(context);
        return 'applied';
      }),
    );
    expect(result).toBe('applied');
    expect(await readEverywhere(store)).toEqual({
      kept: 'after',
      cleared: undefined,
      records: [RECORDS.second],
      schema: { name: 'contract', version: 2 },
      refused: [{ ...REFUSED, revision: 8 }],
    });
  });

  it('rolls an applied attempt back with its transaction', async () => {
    const store = await makeStore();
    await seed(store);
    const before = await readEverywhere(store);
    await expect(
      store.withTransaction(async (transaction) => {
        await transaction.attempt(writeEverywhere);
        throw new Error('outer failure');
      }),
    ).rejects.toThrow('outer failure');
    expect(await readEverywhere(store)).toEqual(before);
  });
}

function describeNestedAttemptCases(makeStore: MakeStore): void {
  it('undoes an inner attempt together with the outer one', async () => {
    const store = await makeStore();
    await seed(store);
    const before = await readEverywhere(store);
    await store.withTransaction(async (transaction) => {
      await expect(
        transaction.attempt(async (outer) => {
          await outer.attempt(writeEverywhere);
          await outer.records.put(RECORDS.third);
          throw new Error('outer refused');
        }),
      ).rejects.toThrow('outer refused');
    });
    expect(await readEverywhere(store)).toEqual(before);
  });

  it('keeps the outer attempt when only the inner one is refused', async () => {
    const store = await makeStore();
    await store.withTransaction((transaction) =>
      transaction.attempt(async (outer) => {
        await outer.records.put(RECORDS.first);
        await outer
          .attempt(async (inner) => {
            await inner.records.delete(RECORDS.first.id);
            throw new Error('inner refused');
          })
          .catch((error: unknown) => {
            expect(error).toMatchObject({ message: 'inner refused' });
          });
      }),
    );
    expect(await store.records.get(RECORDS.first.id)).toEqual(RECORDS.first);
  });
}
