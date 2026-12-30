import {
  KeyValueScopedPersistenceRegistryStore,
  listScopedPersistenceRegistryEntries,
  resolveScopedStore,
} from '@baukit/data-contracts';
import type { ContractTestRecord } from '@baukit/data-contracts/vitest';
import { expect, it } from 'vitest';

import { openDexieStore } from './index.js';

const KEY = 'accounts';

it('keeps the accounts that two tabs add to one IndexedDB registry at the same time', async () => {
  const databaseName = `baukit-two-tabs-${crypto.randomUUID()}`;
  const openTab = async () => {
    const store = await openDexieStore<ContractTestRecord>(databaseName);
    const registry = new KeyValueScopedPersistenceRegistryStore(
      {
        get: async (key) => {
          const value = await store.keyValues.get(key);
          return typeof value === 'string' ? value : null;
        },
        set: (key, value) => store.keyValues.set(key, value),
      },
      `${databaseName}:${KEY}`,
    );
    return { store, registry };
  };
  const tabs = await Promise.all([openTab(), openTab()]);

  await Promise.all(
    tabs.flatMap(({ registry }, tab) =>
      ['first', 'second', 'third'].map((name) =>
        resolveScopedStore({ namespace: 'demo', subject: `${name}-${String(tab)}`, registry }),
      ),
    ),
  );

  const [tab] = tabs;
  const entries = await listScopedPersistenceRegistryEntries({
    namespace: 'demo',
    registry: tab.registry,
  });
  expect(entries.map(({ subject }) => subject).sort()).toEqual([
    'first-0',
    'first-1',
    'second-0',
    'second-1',
    'third-0',
    'third-1',
  ]);
  await Promise.all(tabs.map(({ store }) => store.close()));
});
