import {
  KeyValueScopedPersistenceRegistryStore,
  listScopedPersistenceRegistryEntries,
  resolveScopedStore,
  ScopedPersistenceLifecycle,
  WebStorageScopedPersistenceRegistryStore,
} from '@baukit/data-contracts';
import type { ContractTestRecord } from '@baukit/data-contracts/vitest';
import { afterEach, expect, it, vi } from 'vitest';

import { dexiePartitionStorage, type DexieStore, openDexieStore } from './index.js';

const KEY = 'accounts';
const DAY = 86_400_000;
const RECORD: ContractTestRecord = { id: 'note', label: 'note', payload: 1 };

afterEach(() => {
  vi.useRealTimers();
});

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
        delete: (key) => store.keyValues.delete(key),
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

it('keeps the data of an account that is open in another tab for 40 days', async () => {
  vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
  const namespace = `baukit-two-tabs-${crypto.randomUUID()}`;
  const clock = { now: Date.now() };
  const openTab = () =>
    new ScopedPersistenceLifecycle<DexieStore<ContractTestRecord>>({
      namespace,
      registry: new WebStorageScopedPersistenceRegistryStore(() => localStorage, namespace),
      open: ({ storeName }) => openDexieStore<ContractTestRecord>(storeName),
      ...dexiePartitionStorage<ContractTestRecord>({
        countUnsentChanges: () => Promise.resolve(0),
      }),
      resetUserScopedState: () => undefined,
      now: () => clock.now,
    });
  const [open, other] = [openTab(), openTab()];
  const partition = await open.selectSubject('account');
  await partition?.persistence.records.put(RECORD);
  const recorded = localStorage.getItem(namespace);
  clock.now += 40 * DAY;
  await vi.advanceTimersByTimeAsync(60_000);
  await vi.waitFor(() => {
    expect(localStorage.getItem(namespace)).not.toBe(recorded);
  });

  const { deleted } = await other.purgeSignedOutPartitions({ unusedForMs: 30 * DAY });

  expect(deleted).toEqual([]);
  await expect(open.current()?.persistence.records.get(RECORD.id)).resolves.toMatchObject(RECORD);
  await open.clear();
});

it('repairs a damaged registry once when two tabs start together', async () => {
  const namespace = `baukit-two-tabs-${crypto.randomUUID()}`;
  const damaged = '{"version":1,"namesp';
  localStorage.setItem(namespace, damaged);
  const report = vi.fn();
  const tabs = ['first', 'second'].map((subject) => ({
    subject,
    lifecycle: new ScopedPersistenceLifecycle<DexieStore<ContractTestRecord>>({
      namespace,
      registry: new WebStorageScopedPersistenceRegistryStore(() => localStorage, namespace),
      repairDamagedRegistry: { report },
      open: ({ storeName }) => openDexieStore<ContractTestRecord>(storeName),
      resetUserScopedState: () => undefined,
    }),
  }));

  await Promise.all(tabs.map(({ subject, lifecycle }) => lifecycle.selectSubject(subject)));

  expect(report).toHaveBeenCalledOnce();
  expect(localStorage.getItem(`${namespace}.damaged`)).toBe(damaged);
  for (const { subject, lifecycle } of tabs) {
    expect(lifecycle.state).toMatchObject({ status: 'ready', partition: { subject } });
    expect(localStorage.getItem(namespace)).toContain(subject);
    await lifecycle.clear();
  }
});
