import * as SecureStore from 'expo-secure-store';
import * as SQLite from 'expo-sqlite';
import { ignoreFailure } from '@baukit/async';
import {
  type ScopedPersistenceRegistryStore,
  SecureStoreScopedPersistenceRegistryStore,
  type TransactionalStorageStore,
} from '@baukit/data-contracts';
import { deleteExpoSqliteDatabase, ExpoSqliteStore } from '@baukit/data-contracts-expo-sqlite';

import type { Item } from './api';
import { PRODUCT_NAME } from './product';

export const partitionRegistry: ScopedPersistenceRegistryStore =
  new SecureStoreScopedPersistenceRegistryStore(
    {
      ...SecureStore,
      setItemAsync: (key, value) =>
        SecureStore.setItemAsync(key, value, {
          keychainAccessible: SecureStore.WHEN_UNLOCKED_THIS_DEVICE_ONLY,
        }),
    },
    `${PRODUCT_NAME}.local-data-registry.v1`,
  );

export async function openPartition(storeName: string): Promise<TransactionalStorageStore<Item>> {
  const database = await SQLite.openDatabaseAsync(`${storeName}.db`, { useNewConnection: true });
  const store = new ExpoSqliteStore<Item>(database, 'product', {
    closeDatabase: true,
  });
  try {
    await store.initialize();
    return store;
  } catch (cause) {
    await ignoreFailure(store.close(), 'the failed open is reported');
    throw cause;
  }
}

export function deletePartition(storeName: string): Promise<void> {
  return deleteExpoSqliteDatabase(
    {
      openDatabase: (name) => SQLite.openDatabaseAsync(name, { useNewConnection: true }),
      deleteDatabase: (name) => SQLite.deleteDatabaseAsync(name),
    },
    `${storeName}.db`,
  );
}
