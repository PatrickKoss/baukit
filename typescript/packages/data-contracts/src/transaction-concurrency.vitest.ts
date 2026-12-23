import { expect, it } from 'vitest';

import {
  type ContractStoreFactory,
  type ContractTestRecord,
  RECORDS,
} from './contract-records.vitest.js';
import type { ReentrantStorageTransaction, TransactionalStorageStore } from './contracts.js';

function nextTask(): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, 0);
  });
}

export function describeConcurrentWriteCases(
  makeStore: ContractStoreFactory<TransactionalStorageStore<ContractTestRecord>>,
): void {
  const records = [RECORDS.first, RECORDS.second, RECORDS.third];

  it('commits writes that run at once', async () => {
    const store = await makeStore();
    await store.withTransaction((transaction) =>
      Promise.all(records.map((record) => transaction.records.put(record))),
    );
    expect((await store.records.list()).items).toEqual(records);
  });

  it('stores nothing when one of several writes that run at once fails', async () => {
    const store = await makeStore();
    const failure = new Error('deliberate rollback');
    await expect(
      store.withTransaction((transaction) =>
        Promise.all([
          ...records.map((record) => transaction.records.put(record)),
          Promise.reject(failure),
        ]),
      ),
    ).rejects.toBe(failure);
    await nextTask();
    expect((await store.records.list()).items).toEqual([]);
  });

  it('commits a write the callback started but did not await', async () => {
    const store = await makeStore();
    await store.withTransaction((transaction) => {
      void transaction.records.put(RECORDS.first);
    });
    await nextTask();
    expect(await store.records.get(RECORDS.first.id)).toEqual(RECORDS.first);
  });

  it('refuses calls on a transaction context after its transaction has ended', async () => {
    const store = await makeStore();
    const retained = await store.withTransaction((transaction) => ({ transaction }));
    await expect(retained.transaction.records.put(RECORDS.first)).rejects.toMatchObject({
      code: 'storage_closed',
    });
    await expect(retained.transaction.withTransaction(() => undefined)).rejects.toMatchObject({
      code: 'storage_closed',
    });
    expect(await store.records.get(RECORDS.first.id)).toBeUndefined();
  });
}

const READS_WHILE_OPEN = 200;

/** Calls the open context from a task of its own and returns whether the write was accepted. */
async function writeFromOutside(
  store: TransactionalStorageStore<ContractTestRecord>,
  end: () => void,
): Promise<boolean> {
  const opened: ReentrantStorageTransaction<ContractTestRecord>[] = [];
  let accepted: boolean | undefined;
  const transaction = store
    .withTransaction(async (context) => {
      await context.records.put(RECORDS.first);
      opened.push(context);
      for (let reads = 0; reads < READS_WHILE_OPEN && accepted === undefined; reads += 1) {
        await context.records.get(RECORDS.first.id);
      }
      end();
    })
    .catch((cause: unknown) => cause);
  while (opened.length === 0) {
    await nextTask();
  }
  await Promise.all(
    opened.map(async (context) => {
      accepted = await context.records.put(RECORDS.second).then(
        () => true,
        () => false,
      );
    }),
  );
  await transaction;
  await nextTask();
  return accepted === true;
}

export function describeOutsideCallCases(
  makeStore: ContractStoreFactory<TransactionalStorageStore<ContractTestRecord>>,
): void {
  it('rolls back a write that code outside the callback makes on the context', async () => {
    const store = await makeStore();
    await writeFromOutside(store, () => {
      throw new Error('deliberate rollback');
    });
    expect((await store.records.list()).items).toEqual([]);
  });

  it('commits a write from outside the callback only when the context accepted it', async () => {
    const store = await makeStore();
    const accepted = await writeFromOutside(store, () => undefined);
    expect((await store.records.list()).items).toEqual(
      accepted ? [RECORDS.first, RECORDS.second] : [RECORDS.first],
    );
  });

  it('accepts root calls after code awaited a call of a failed transaction', async () => {
    const store = await makeStore();
    let write: Promise<void> = Promise.resolve();
    await expect(
      store.withTransaction((transaction) => {
        write = transaction.records.put(RECORDS.first);
        throw new Error('deliberate rollback');
      }),
    ).rejects.toThrow('deliberate rollback');
    await Promise.allSettled([write]);
    expect((await store.records.list()).items).toEqual([]);
    await Promise.allSettled([write]);
    await store.records.put(RECORDS.second);
    await Promise.allSettled([write]);
    await store.withTransaction((transaction) => transaction.records.put(RECORDS.third));
    expect((await store.records.list()).items).toEqual([RECORDS.second, RECORDS.third]);
  });
}
