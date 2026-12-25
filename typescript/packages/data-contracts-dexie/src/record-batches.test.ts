import type { StoredRecord } from '@baukit/data-contracts';
import { Dexie } from 'dexie';
import { IDBFactory, IDBKeyRange, IDBObjectStore } from 'fake-indexeddb';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { DexieRecordStore, type DexieStore, openDexieStore } from './index.js';

const ROWS: readonly StoredRecord[] = ['a', 'b', 'c'].map((id) => ({ id }));

const opened: { close: () => unknown }[] = [];

afterEach(async () => {
  vi.restoreAllMocks();
  await Promise.all(opened.splice(0).map((store) => store.close()));
});

async function openStore(): Promise<DexieStore<StoredRecord>> {
  const store = await openDexieStore<StoredRecord>('batches', {
    indexedDB: new IDBFactory(),
    IDBKeyRange,
  });
  opened.push(store);
  await store.records.put({ id: 'kept' });
  return store;
}

/** IndexedDB takes the first row of the next batch and refuses the second. */
function failAtSecondRow(): void {
  const { value: put } = Object.getOwnPropertyDescriptor(IDBObjectStore.prototype, 'put') as {
    value: (...args: unknown[]) => IDBRequest<IDBValidKey>;
  };
  let calls = 0;
  vi.spyOn(IDBObjectStore.prototype, 'put').mockImplementation(function (
    this: IDBObjectStore,
    ...args
  ) {
    calls += 1;
    if (calls === 2) throw new DOMException('no space', 'QuotaExceededError');
    return put.apply(this, args);
  });
}

async function ids(store: DexieStore<StoredRecord>): Promise<string[]> {
  return (await store.records.list()).items.map(({ id }) => id);
}

describe('batches of records in IndexedDB', () => {
  it('leaves no row behind when a later row fails', async () => {
    const store = await openStore();
    failAtSecondRow();
    await expect(store.records.putMany(ROWS)).rejects.toMatchObject({
      code: 'storage_quota_exceeded',
    });
    expect(await ids(store)).toEqual(['kept']);
  });

  it('aborts the transaction, also when its callback catches the failure', async () => {
    const store = await openStore();
    failAtSecondRow();
    await expect(
      store.withTransaction(async ({ records }) => {
        await records.putMany(ROWS).catch(() => undefined);
      }),
    ).rejects.toThrow();
    expect(await ids(store)).toEqual(['kept']);
  });

  it('reports the failure of a batch in an attempt', async () => {
    const store = await openStore();
    failAtSecondRow();
    await expect(
      store.withTransaction((transaction) =>
        transaction.attempt(({ records }) => records.putMany(ROWS)),
      ),
    ).rejects.toMatchObject({ code: 'storage_quota_exceeded' });
    expect(await ids(store)).toEqual(['kept']);
  });

  it('reports the error of the row and not a summary', async () => {
    const database = new Dexie('unique', { indexedDB: new IDBFactory(), IDBKeyRange });
    opened.push(database);
    database.version(1).stores({ records: 'id, &payload' });
    const table = database.table<{ id: string; payload: string }, string>('records');
    await database.open();
    await table.put({ id: 'other', payload: '{"id":"b"}' });
    const records = new DexieRecordStore<StoredRecord>(table, () => undefined);

    await expect(records.putMany(ROWS)).rejects.toMatchObject({ name: 'ConstraintError' });
    expect(await table.toCollection().primaryKeys()).toEqual(['other']);
  });
});
