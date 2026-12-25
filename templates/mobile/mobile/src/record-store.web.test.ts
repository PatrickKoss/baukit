{% if context.pwa and not context.web %}import 'fake-indexeddb/auto';
import { expect, it, jest } from '@jest/globals';

jest.mock('expo-sqlite', () => {
  throw new Error('Expo SQLite is not for the browser');
});

import { PRODUCT_NAME } from './product';
import { openAppPreferenceStore } from './record-store.web';

it('keeps the preferences in the browser until their owner deletes them', async () => {
  const first = await openAppPreferenceStore();
  await first.records.put({
    id: 'anna',
    language: 'de',
    mode: 'dark',
    primary: 'product',
    secondary: 'teal',
    analytics_consent: 'unknown',
  });
  await first.close();

  const second = await openAppPreferenceStore();
  expect(await second.records.get('anna')).toMatchObject({ language: 'de', mode: 'dark' });
  await second.records.delete('anna');
  expect(await second.records.get('anna')).toBeUndefined();
  await second.close();
  expect((await indexedDB.databases()).map(({ name }) => name)).toEqual([
    `${PRODUCT_NAME}-preferences`,
  ]);
});
{% endif %}