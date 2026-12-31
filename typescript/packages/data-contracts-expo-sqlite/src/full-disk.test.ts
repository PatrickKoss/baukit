import { expect, it } from 'vitest';

import { ExpoSqliteStore } from './index.js';
import { NodeSqliteDatabase, type NodeSqliteConnection } from './testing.js';

const LARGE_TEXT = 'x'.repeat(100_000);

/** Gives transactions no page beyond those the file has, as on a full disk. */
class FullDatabase extends NodeSqliteDatabase {
  public isFull = false;

  public override withExclusiveTransactionAsync(
    task: (transaction: NodeSqliteConnection) => Promise<void>,
  ): Promise<void> {
    return super.withExclusiveTransactionAsync(async (transaction) => {
      if (this.isFull) await transaction.execAsync('PRAGMA max_page_count = 1');
      await task(transaction);
    });
  }
}

it('rejects a write to a full disk with the code for full storage and keeps what was there', async () => {
  const database = new FullDatabase();
  const store = new ExpoSqliteStore(database, 'device', { closeDatabase: true });
  await store.initialize();
  await store.keyValues.set('small', 'before');
  database.isFull = true;

  const writing = store.withTransaction(async ({ keyValues }) => {
    await keyValues.set('small', 'after');
    await keyValues.set('large', LARGE_TEXT);
  });

  await expect(writing).rejects.toMatchObject({ code: 'storage_quota_exceeded' });
  database.isFull = false;
  expect(await store.keyValues.get('small')).toBe('before');
  expect(await store.keyValues.get('large')).toBeUndefined();
  await store.close();
});
