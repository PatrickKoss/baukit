import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import type { StoredRecord } from '@baukit/data-contracts';
import { openDexieStore } from '@baukit/data-contracts-dexie';
import { ExpoSqliteStore } from '@baukit/data-contracts-expo-sqlite';
import { NodeSqliteDatabase } from '@baukit/data-contracts-expo-sqlite/testing';
import { Dexie } from 'dexie';
import { IDBFactory, IDBKeyRange } from 'fake-indexeddb';

import type { RequestConformanceDevice } from '../requests-conformance.js';

export function dexieDevice(): Promise<RequestConformanceDevice> {
  const options = { indexedDB: new IDBFactory(), IDBKeyRange };
  return Promise.resolve({
    open: (partition) => openDexieStore<StoredRecord>(partition, options),
    erase: (partition) => new Dexie(partition, options).delete(),
  });
}

export function sqliteDevice(): Promise<RequestConformanceDevice> {
  const directory = mkdtempSync(join(tmpdir(), 'baukit-requests-'));
  return Promise.resolve({
    open: async (partition) => {
      const database = new NodeSqliteDatabase(join(directory, `${partition}.db`));
      const store = new ExpoSqliteStore<StoredRecord>(database, 'app', { closeDatabase: true });
      await store.initialize();
      return store;
    },
    erase: (partition) => {
      rmSync(join(directory, `${partition}.db`), { force: true });
      return Promise.resolve();
    },
    dispose: () => {
      rmSync(directory, { recursive: true, force: true });
      return Promise.resolve();
    },
  });
}
