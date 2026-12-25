import { InMemoryStore, type TransactionalStorageStore } from '@baukit/data-contracts';
import { openDexieStore } from '@baukit/data-contracts-dexie';
import { ExpoSqliteStore } from '@baukit/data-contracts-expo-sqlite';
import { NodeSqliteDatabase } from '@baukit/data-contracts-expo-sqlite/testing';
import { IDBFactory, IDBKeyRange } from 'fake-indexeddb';
import { describe, it } from 'vitest';

import { createSyncConformanceTests } from './conformance.js';
import { type DeviceRecord, storeAdapter } from './test-support/conformance-store-device.js';

async function openSqliteStore(): Promise<ExpoSqliteStore<DeviceRecord>> {
  const store = new ExpoSqliteStore<DeviceRecord>(new NodeSqliteDatabase(), 'device', {
    closeDatabase: true,
  });
  await store.initialize();
  return store;
}

describe.each<[string, () => Promise<TransactionalStorageStore<DeviceRecord>>]>([
  ['memory', () => Promise.resolve(new InMemoryStore<DeviceRecord>())],
  ['Dexie', () => openDexieStore('device', { indexedDB: new IDBFactory(), IDBKeyRange })],
  ['Expo SQLite', openSqliteStore],
])('a device that applies pulled rows on the %s store', (_, openStore) => {
  for (const testCase of createSyncConformanceTests(storeAdapter(openStore))) {
    it(testCase.name, () => testCase.run());
  }
});
