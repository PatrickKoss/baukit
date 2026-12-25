import { afterEach, describe, expect, it, jest } from '@jest/globals';
import { NodeSqliteDatabase } from '@baukit/data-contracts-expo-sqlite/testing';

const mockDatabase = new NodeSqliteDatabase();
const mockOpenDatabase = jest.fn<(name: string, options: object) => Promise<NodeSqliteDatabase>>(
  () => Promise.resolve(mockDatabase),
);
jest.mock('expo-sqlite', () => ({
  openDatabaseAsync: (name: string, options: object) => mockOpenDatabase(name, options),
}));

import { PRODUCT_NAME } from './product';
import { openAppPreferenceStore } from './record-store';

afterEach(() => mockDatabase.closeAsync());

describe('app preference store', () => {
  it('keeps app preferences in their own collection', async () => {
    const store = await openAppPreferenceStore();
    await store.records.put({
      id: 'appearance',
      language: 'system',
      mode: 'dark',
      primary: 'product',
      secondary: 'teal',
      analytics_consent: 'unknown',
    });

    expect(mockOpenDatabase).toHaveBeenCalledWith(`${PRODUCT_NAME}-preferences.db`, {
      useNewConnection: true,
    });
    expect(await mockDatabase.getAllAsync('SELECT namespace, id FROM baukit_records')).toEqual([
      { namespace: 'app-preferences', id: 'appearance' },
    ]);
  });
});
