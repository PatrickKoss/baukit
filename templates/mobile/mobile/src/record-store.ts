import { SqliteRecordStore, type ExpoSqliteDatabase } from '@baukit/data-contracts-expo-sqlite';
import type { RecordStore } from '@baukit/data-contracts';

import type { AppPreferenceRecord } from './app-preferences';

export async function createAppPreferenceRecordStore(
  database: ExpoSqliteDatabase,
): Promise<RecordStore<AppPreferenceRecord>> {
  const store = new SqliteRecordStore<AppPreferenceRecord>(database, 'app-preferences');
  await store.initialize();
  return store;
}
