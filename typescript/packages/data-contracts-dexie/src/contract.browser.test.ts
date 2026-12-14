import type { ContractTestRecord } from '@baukit/data-contracts/vitest';
import {
  describeKeyValueContract,
  describeScopedPersistenceContract,
  describeStorageDifferentialContract,
  describeTransactionalStorageContract,
} from '@baukit/data-contracts/vitest';
import { afterEach } from 'vitest';

import { type DexieStore, dexiePartitionStorage, openDexieStore } from './index.js';

const stores: DexieStore<ContractTestRecord>[] = [];
let nextDatabase = 0;

async function makeStore(): Promise<DexieStore<ContractTestRecord>> {
  const name = `baukit-browser-contract-${String(++nextDatabase)}-${crypto.randomUUID()}`;
  const store = await openDexieStore<ContractTestRecord>(name);
  stores.push(store);
  return store;
}

afterEach(async () => {
  await Promise.all(stores.splice(0).map((store) => store.close()));
});

describeKeyValueContract(async () => (await makeStore()).keyValues);
describeTransactionalStorageContract(makeStore);
describeStorageDifferentialContract(makeStore);
describeScopedPersistenceContract(() => {
  const prefix = `baukit-browser-identity-${crypto.randomUUID()}`;
  const storage = dexiePartitionStorage({
    databaseName: ({ storeName }) => `${prefix}-${storeName}`,
    countUnsentChanges: () => Promise.resolve(0),
  });
  return {
    open: async (storeName) => {
      const store = await openDexieStore<ContractTestRecord>(`${prefix}-${storeName}`);
      stores.push(store);
      return store;
    },
    erase: (storeName) => storage.erase({ subject: 'any', storeName }),
    remaining: async (storeName) =>
      (await indexedDB.databases()).flatMap(({ name }) =>
        name === `${prefix}-${storeName}` ? [name] : [],
      ),
  };
});
