import type { StoredRecord } from '@baukit/data-contracts';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { ExpoSqliteStore } from './index.js';
import { NodeSqliteDatabase } from './testing.js';

const NAMESPACE = 'batches';
const REFUSED_ID = 'row-0700';
const FAILURE = 'disk is full';

const databases: NodeSqliteDatabase[] = [];

afterEach(async () => {
  await Promise.all(databases.splice(0).map((database) => database.closeAsync()));
});

function rows(count: number): StoredRecord[] {
  return Array.from({ length: count }, (_, index) => ({
    id: `row-${String(index).padStart(4, '0')}`,
  }));
}

async function openStore() {
  const database = new NodeSqliteDatabase();
  databases.push(database);
  const store = new ExpoSqliteStore<StoredRecord>(database, NAMESPACE);
  await store.initialize();
  await store.records.put({ id: 'kept' });
  return { database, store };
}

/** SQLite fails in the third statement of a batch of 1,000 records. */
async function failLate(database: NodeSqliteDatabase, action: 'ABORT' | 'ROLLBACK'): Promise<void> {
  await database.execAsync(
    `CREATE TRIGGER refuse BEFORE INSERT ON baukit_records WHEN NEW.id = '${REFUSED_ID}' BEGIN SELECT RAISE(${action}, '${FAILURE}'); END;`,
  );
}

async function ids(store: ExpoSqliteStore<StoredRecord>): Promise<string[]> {
  return (await store.records.list({ limit: 1_000 })).items.map(({ id }) => id);
}

describe('batches of records in SQLite', () => {
  it.each(['ABORT', 'ROLLBACK'] as const)(
    'leaves no row behind when a later statement fails with %s',
    async (action) => {
      const { database, store } = await openStore();
      await failLate(database, action);
      await expect(store.records.putMany(rows(1_000))).rejects.toThrow(FAILURE);
      expect(await ids(store)).toEqual(['kept']);
      await store.records.putMany(rows(600));
      expect(await ids(store)).toHaveLength(601);
    },
  );

  it('keeps the earlier writes of a transaction that catches the failure', async () => {
    const { database, store } = await openStore();
    await failLate(database, 'ABORT');
    await store.withTransaction(async ({ records }) => {
      await records.put({ id: 'before' });
      await expect(records.putMany(rows(1_000))).rejects.toThrow(FAILURE);
      await records.put({ id: 'then' });
    });
    expect(await ids(store)).toEqual(['before', 'kept', 'then']);
  });

  it('leaves out writes that run at the same time as a failed batch', async () => {
    const { database, store } = await openStore();
    await failLate(database, 'ABORT');
    const results = await Promise.allSettled([
      store.records.putMany(rows(1_000)),
      store.records.put({ id: 'other' }),
    ]);
    expect(results.map(({ status }) => status)).toEqual(['rejected', 'fulfilled']);
    expect(await ids(store)).toEqual(['kept', 'other']);
  });

  it('finds the IDs of a prefix in the index', async () => {
    const { database, store } = await openStore();
    const getAll = vi.spyOn(database, 'getAllAsync');
    await store.records.list({ prefix: 'row-' });
    const query = String(getAll.mock.lastCall?.[0]);
    const plan = await database.getAllAsync<{ detail: string }>(`EXPLAIN QUERY PLAN ${query}`, [
      NAMESPACE,
      'row-',
      'row.',
      10,
    ]);
    expect(plan.map(({ detail }) => detail)).toEqual([
      expect.stringMatching(/^SEARCH .* \(namespace=\? AND id>\? AND id<\?\)$/u),
    ]);
  });
});
