import {
  applyPulledRows,
  type PulledRow,
  ScopedPersistenceLifecycle,
  WebStorageScopedPersistenceRegistryStore,
} from '@baukit/data-contracts';
import type { ContractTestRecord } from '@baukit/data-contracts/vitest';
import { Dexie, type Transaction } from 'dexie';
import { expect, it } from 'vitest';

import {
  DEXIE_REFUSED_ROWS_SCHEMA,
  dexiePartitionStorage,
  dexieRowRefusal,
  dexieRowTransaction,
  type DexieStore,
  enableAttempts,
  openDexieStore,
} from './index.js';

const DAY = 86_400_000;

function tag(id: string, revision: number, slug: string): PulledRow {
  return { type: 'tag', id, revision, content: slug };
}

function pull(database: Dexie, rows: readonly PulledRow[]) {
  return database.transaction('rw', database.tables, (transaction) =>
    applyPulledRows<Transaction>({
      transaction: dexieRowTransaction(transaction, 'refused'),
      rows,
      pullCompleted: true,
      appVersion: '1.0.0',
      refusalOf: dexieRowRefusal,
      applyRow: async (context, { id, content }) => {
        await context.table('tags').put({ id, slug: content });
      },
      releaseUniqueValues: async (context, { id }) => {
        await context.table('tags').update(id, { slug: `released:${id}` });
      },
    }),
  );
}

it('keeps a refused row and swaps unique values in the database of the browser', async () => {
  const database = new Dexie(`baukit-refused-${crypto.randomUUID()}`);
  database.version(1).stores({ tags: 'id, &slug', refused: DEXIE_REFUSED_ROWS_SCHEMA });
  enableAttempts(database);

  expect(await pull(database, [tag('a', 1, 'x'), tag('b', 2, 'x'), tag('c', 3, 'z')])).toEqual([
    { type: 'tag', refusal: 'conflict', count: 1 },
  ]);
  expect(await pull(database, [tag('a', 4, 'z'), tag('c', 5, 'x'), tag('b', 6, 'y')])).toEqual([]);
  expect(await database.table('tags').toArray()).toEqual([
    { id: 'a', slug: 'z' },
    { id: 'b', slug: 'y' },
    { id: 'c', slug: 'x' },
  ]);
  expect(await database.table('refused').count()).toBe(0);
  await database.delete();
});

it('deletes the refused rows of an account that has been signed out for 90 days', async () => {
  const namespace = `baukit-refused-${crypto.randomUUID()}`;
  let now = Date.now();
  const tab = new ScopedPersistenceLifecycle<DexieStore<ContractTestRecord>>({
    namespace,
    registry: new WebStorageScopedPersistenceRegistryStore(() => localStorage, namespace),
    now: () => now,
    open: ({ storeName }) => openDexieStore<ContractTestRecord>(storeName),
    ...dexiePartitionStorage<ContractTestRecord>({
      countUnsentChanges: async (store) => (await store.records.list()).items.length,
    }),
    resetUserScopedState: () => undefined,
  });
  const partition = await tab.selectSubject('account-a');
  await partition?.persistence.refusedRows.put({
    ...tag('a', 1, 'private'),
    refusal: 'invalid',
    refusedAt: now,
    appVersion: '1.0.0',
  });
  await tab.selectSubject('account-b');
  now += 91 * DAY;

  const { deleted } = await tab.purgeSignedOutPartitions({ unusedForMs: 90 * DAY });
  expect(deleted).toMatchObject([{ subject: 'account-a' }]);
  const names = (await indexedDB.databases()).map(({ name }) => name);
  expect(names).not.toContain(partition?.storeName);
  await tab.clear();
});
