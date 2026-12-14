import type { ContractTestRecord } from '@baukit/data-contracts/vitest';
import {
  describeKeyValueContract,
  describeRecordStoreContract,
  describeSchemaMetadataContract,
  describeScopedPersistenceContract,
  describeStorageDifferentialContract,
  describeTransactionalStorageContract,
} from '@baukit/data-contracts/vitest';
import { IDBFactory, IDBKeyRange } from 'fake-indexeddb';
import { afterEach, describe, expect, it } from 'vitest';

import { type DexieStore, dexiePartitionStorage, openDexieStore } from './index.js';

const stores: DexieStore<ContractTestRecord>[] = [];
let nextDatabase = 0;

async function makeStore(): Promise<DexieStore<ContractTestRecord>> {
  const name = `baukit-dexie-contract-${String(++nextDatabase)}`;
  const store = await openDexieStore<ContractTestRecord>(name, {
    indexedDB: new IDBFactory(),
    IDBKeyRange,
  });
  stores.push(store);
  return store;
}

afterEach(async () => {
  await Promise.all(stores.splice(0).map((store) => store.close()));
});

describeKeyValueContract(async () => (await makeStore()).keyValues);
describeRecordStoreContract(async () => (await makeStore()).records);
describeSchemaMetadataContract(async () => (await makeStore()).schemaMetadata);
describeTransactionalStorageContract(makeStore);
describeStorageDifferentialContract(makeStore);
describeScopedPersistenceContract(() => {
  const indexedDB = new IDBFactory();
  return {
    open: async (storeName) => {
      const store = await openDexieStore<ContractTestRecord>(storeName, {
        indexedDB,
        IDBKeyRange,
      });
      stores.push(store);
      return store;
    },
    erase: (storeName) => {
      const storage = dexiePartitionStorage({
        indexedDB,
        IDBKeyRange,
        countUnsentChanges: () => Promise.resolve(0),
      });
      return storage.erase({ subject: 'any', storeName });
    },
    remaining: async (storeName) =>
      (await indexedDB.databases()).flatMap(({ name }) => (name === storeName ? [name] : [])),
  };
});

describe('DexieStore', () => {
  it('clears a prefix made only of the highest code unit', async () => {
    const { keyValues } = await makeStore();
    const max = String.fromCharCode(0xffff);
    for (const key of [max, `${max}${max}`, `${max}a`, 'z']) {
      await keyValues.set(key, key);
    }

    await keyValues.clearPrefix(max);

    await expect(keyValues.get(`${max}a`)).resolves.toBeUndefined();
    await expect(keyValues.get(`${max}${max}`)).resolves.toBeUndefined();
    await expect(keyValues.get('z')).resolves.toBe('z');
  });

  it('isolates separate databases', async () => {
    const first = await makeStore();
    const second = await makeStore();
    await first.keyValues.set('same', 'first');
    await second.keyValues.set('same', 'second');
    await expect(first.keyValues.get('same')).resolves.toBe('first');
    await expect(second.keyValues.get('same')).resolves.toBe('second');
  });

  it('commits the complete write set across callback microtasks', async () => {
    const store = await makeStore();
    await store.withTransaction(async (transaction) => {
      await transaction.records.put({ id: 'a', label: 'first', payload: 1 });
      await Promise.resolve('callback microtask');
      await transaction.records.put({ id: 'b', label: 'second', payload: 2 });
    });
    await expect(store.records.list()).resolves.toMatchObject({
      items: [
        { id: 'a', label: 'first', payload: 1 },
        { id: 'b', label: 'second', payload: 2 },
      ],
    });
  });
});

describe('dexiePartitionStorage', () => {
  it('counts unsent changes in a closed database and deletes it, also twice', async () => {
    const indexedDB = new IDBFactory();
    const storage = dexiePartitionStorage<ContractTestRecord>({
      indexedDB,
      IDBKeyRange,
      countUnsentChanges: async (store) => (await store.records.list()).items.length,
    });
    const context = { subject: 'account-a', storeName: 'partition' };
    const store = await openDexieStore<ContractTestRecord>('partition', { indexedDB, IDBKeyRange });
    await store.records.put({ id: 'one', label: 'unsent', payload: 1 });
    await store.close();

    expect(await storage.countUnsentChanges(context)).toBe(1);
    await storage.erase(context);
    await storage.erase(context);

    expect(await indexedDB.databases()).toEqual([]);
  });
});
