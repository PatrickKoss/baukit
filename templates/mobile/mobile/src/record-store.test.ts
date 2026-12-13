import { afterEach, describe, expect, it } from '@jest/globals';
import { NodeSqliteDatabase } from '@baukit/data-contracts-expo-sqlite/testing';

import { createAppPreferenceRecordStore } from './record-store';

const database = new NodeSqliteDatabase();

afterEach(() => database.closeAsync());

describe('app preference record store', () => {
  it('keeps app preferences in their own collection', async () => {
    const store = await createAppPreferenceRecordStore(database);
    await store.put({
      id: 'appearance',
      language: 'system',
      mode: 'dark',
      primary: 'product',
      secondary: 'teal',
      analytics_consent: 'unknown',
    });

    expect(await database.getAllAsync('SELECT namespace, id FROM baukit_records')).toEqual([
      { namespace: 'app-preferences', id: 'appearance' },
    ]);
  });
});
