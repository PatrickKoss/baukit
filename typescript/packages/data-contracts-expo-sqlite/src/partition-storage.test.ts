import { copyFileSync, existsSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import type { ContractTestRecord } from '@baukit/data-contracts/vitest';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { ExpoSqliteStore, expoSqlitePartitionStorage } from './index.js';
import { NodeSqliteDatabase } from './testing.js';

const context = { subject: 'account-a', storeName: 'partition' };
let directory: string;

beforeEach(() => {
  directory = mkdtempSync(join(tmpdir(), 'baukit-partition-'));
});

afterEach(() => {
  rmSync(directory, { recursive: true, force: true });
});

/** Deletes only the main file and rejects a missing one, as `deleteDatabaseAsync` does. */
function deleteAsExpoDoes(name: string): Promise<void> {
  const path = join(directory, name);
  if (!existsSync(path)) return Promise.reject(new Error(`Database ${name} not found`));
  rmSync(path);
  return Promise.resolve();
}

const storage = expoSqlitePartitionStorage<ContractTestRecord>({
  openDatabase: (name) =>
    Promise.resolve().then(() => new NodeSqliteDatabase(join(directory, name))),
  deleteDatabase: deleteAsExpoDoes,
  namespace: 'product',
  countUnsentChanges: async (store) => (await store.records.list()).items.length,
});

async function writeRecord(database: NodeSqliteDatabase): Promise<void> {
  const store = new ExpoSqliteStore<ContractTestRecord>(database, 'product');
  await store.initialize();
  await store.records.put({ id: 'one', label: 'secret', payload: 1 });
}

async function leaveFilesOfACrashedApp(): Promise<void> {
  const running = new NodeSqliteDatabase(join(directory, 'running'));
  await running.execAsync('PRAGMA journal_mode = WAL');
  await writeRecord(running);
  for (const suffix of ['', '-wal']) {
    copyFileSync(join(directory, `running${suffix}`), join(directory, `partition.db${suffix}`));
  }
  await running.closeAsync();
  rmSync(join(directory, 'running'));
}

describe('expoSqlitePartitionStorage', () => {
  it('counts unsent changes and closes the file again', async () => {
    const database = new NodeSqliteDatabase(join(directory, 'partition.db'));
    await writeRecord(database);
    await database.closeAsync();

    expect(await storage.countUnsentChanges(context)).toBe(1);
    await storage.erase(context);
    expect(readdirSync(directory)).toEqual([]);
  });

  it('deletes the write-ahead log of a crashed app', async () => {
    await leaveFilesOfACrashedApp();
    expect(readdirSync(directory)).toEqual(['partition.db', 'partition.db-wal']);

    await storage.erase(context);

    expect(readdirSync(directory)).toEqual([]);
  });

  it('succeeds when an earlier attempt already deleted the file', async () => {
    await storage.erase(context);
    await storage.erase(context);

    expect(readdirSync(directory)).toEqual([]);
  });

  it('deletes a file that is not a readable database', async () => {
    for (const name of ['partition.db', 'partition.db-wal']) {
      writeFileSync(join(directory, name), 'not a database'.repeat(100));
    }

    await expect(storage.countUnsentChanges(context)).rejects.toThrow();
    await storage.erase(context);

    expect(readdirSync(directory)).toEqual([]);
  });
});
