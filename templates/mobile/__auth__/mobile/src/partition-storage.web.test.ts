{% if context.pwa and not context.web %}import 'fake-indexeddb/auto';
import { beforeEach, expect, it, jest } from '@jest/globals';
import { ScopedPersistenceLifecycle } from '@baukit/data-contracts';

jest.mock('expo-sqlite', () => {
  throw new Error('Expo SQLite is not for the browser');
});
jest.mock('expo-secure-store', () => {
  throw new Error('Expo SecureStore is not for the browser');
});

import { deviceStorage } from './device-storage.web';
import { deletePartition, openPartition, partitionRegistry } from './partition-storage.web';

const stored = new Map<string, string>();
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true,
  value: {
    getItem: (key: string) => stored.get(key) ?? null,
    setItem: (key: string, value: string) => {
      stored.set(key, value);
    },
    removeItem: (key: string) => {
      stored.delete(key);
    },
  },
});

beforeEach(() => {
  stored.clear();
});

function lifecycle() {
  return new ScopedPersistenceLifecycle({
    namespace: 'product',
    registry: partitionRegistry,
    digest: () => Promise.resolve('a'.repeat(64)),
    open: ({ storeName }) => openPartition(storeName),
    erase: ({ storeName }) => deletePartition(storeName),
    resetUserScopedState: () => undefined,
  });
}

it('opens the data of a profile again and deletes all of it, also while another tab has it open', async () => {
  const dexieWarning = jest.spyOn(console, 'warn').mockImplementation(() => undefined);
  const firstPage = lifecycle();
  await firstPage.selectSubject('profile-a');
  if (firstPage.state.status !== 'ready') throw new Error('Expected a ready partition.');
  await firstPage.state.partition.persistence.records.put({ id: 'one', name: 'First' });
  const otherTab = await openPartition(firstPage.state.partition.storeName);

  const nextPage = lifecycle();
  await nextPage.selectSubject('profile-a');
  if (nextPage.state.status !== 'ready') throw new Error('Expected a ready partition.');
  expect(await nextPage.state.partition.persistence.records.get('one')).toEqual({
    id: 'one',
    name: 'First',
  });
  await nextPage.eraseActivePartition();

  expect(await indexedDB.databases()).toEqual([]);
  expect([...stored.values()].join()).not.toContain('profile-a');
  expect(dexieWarning).toHaveBeenCalled();
  await otherTab.close();
});

it('keeps small records in the browser', async () => {
  await deviceStorage.set('marker', '1');
  expect(await deviceStorage.get('marker')).toBe('1');
  await deviceStorage.delete('marker');
  expect(await deviceStorage.get('marker')).toBeNull();
});
{% endif %}