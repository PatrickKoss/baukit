import * as SQLite from 'expo-sqlite';
import { ignoreFailure } from '@baukit/async';
import type { RecordStore } from '@baukit/data-contracts';
import { SqliteRecordStore } from '@baukit/data-contracts-expo-sqlite';

import type { AppPreferenceRecord } from './app-preferences';
import { PRODUCT_NAME } from './product';

export interface AppPreferenceStore {
  readonly records: RecordStore<AppPreferenceRecord>;
  readonly close: () => Promise<void>;
}

export async function openAppPreferenceStore(): Promise<AppPreferenceStore> {
  const database = await SQLite.openDatabaseAsync(`${PRODUCT_NAME}-preferences.db`, {
    useNewConnection: true,
  });
  const records = new SqliteRecordStore<AppPreferenceRecord>(database, 'app-preferences');
  try {
    await records.initialize();
  } catch (cause) {
    await ignoreFailure(database.closeAsync(), 'the failed open is reported');
    throw cause;
  }
  return { records, close: () => database.closeAsync() };
}
