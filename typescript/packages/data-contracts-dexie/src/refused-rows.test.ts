import {
  applyPulledRows,
  type PulledRow,
  RowRefusedError,
  StorageError,
} from '@baukit/data-contracts';
import { Dexie, type Table, type Transaction } from 'dexie';
import { IDBFactory, IDBKeyRange } from 'fake-indexeddb';
import { afterEach, describe, expect, it } from 'vitest';

import {
  DEXIE_REFUSED_ROWS_SCHEMA,
  dexieRowRefusal,
  dexieRowTransaction,
  enableAttempts,
  openDexieStore,
} from './index.js';

interface Tag {
  readonly id: string;
  readonly slug: string;
}

const databases: Dexie[] = [];

async function openDatabase(prepare: (database: Dexie) => void = enableAttempts): Promise<Dexie> {
  const database = new Dexie('product', { indexedDB: new IDBFactory(), IDBKeyRange });
  database.version(1).stores({
    tags: 'id, &slug',
    log: '++',
    refused: DEXIE_REFUSED_ROWS_SCHEMA,
  });
  prepare(database);
  databases.push(database);
  await database.open();
  return database;
}

afterEach(() => {
  for (const database of databases.splice(0)) database.close();
});

function tags(source: Dexie | Transaction): Table<Tag, string> {
  return source instanceof Dexie ? source.table('tags') : source.table<Tag, string>('tags');
}

function isTag(value: unknown): value is Tag {
  if (typeof value !== 'object' || value === null) return false;
  return 'id' in value && 'slug' in value && typeof value.slug === 'string';
}

function tag(id: string, revision: number, slug: string): PulledRow {
  return { type: 'tag', id, revision, content: { id, slug } };
}

function pull(database: Dexie, rows: readonly PulledRow[]) {
  return database.transaction('rw', database.tables, (transaction) =>
    applyPulledRows({
      transaction: dexieRowTransaction(transaction, 'refused'),
      rows,
      pullCompleted: true,
      appVersion: '1.0.0',
      refusalOf: dexieRowRefusal,
      applyRow: async (context, { content }) => {
        if (!isTag(content)) throw new RowRefusedError('invalid');
        await tags(context).put(content);
      },
      releaseUniqueValues: async (context, { id }) => {
        await tags(context).update(id, { slug: `released:${id}` });
      },
    }),
  );
}

describe('applyPulledRows on a product database', () => {
  it('keeps a row that a unique index refuses and stores the others', async () => {
    const database = await openDatabase();
    const report = await pull(database, [tag('a', 1, 'x'), tag('b', 2, 'x'), tag('c', 3, 'z')]);

    expect(report).toEqual([{ type: 'tag', refusal: 'conflict', count: 1 }]);
    expect((await tags(database).toArray()).map(({ id }) => id)).toEqual(['a', 'c']);
    expect(await database.table('refused').count()).toBe(1);
  });

  it('swaps a unique value between two rows', async () => {
    const database = await openDatabase();
    await pull(database, [tag('a', 1, 'x'), tag('b', 2, 'y')]);
    expect(await pull(database, [tag('a', 3, 'y'), tag('b', 4, 'x')])).toEqual([]);
    expect(await tags(database).toArray()).toEqual([
      { id: 'a', slug: 'y' },
      { id: 'b', slug: 'x' },
    ]);
    expect(await database.table('refused').count()).toBe(0);
  });
});

describe('attempts on a product database', () => {
  it('undoes every kind of write', async () => {
    const database = await openDatabase();
    await tags(database).bulkAdd([
      { id: 'a', slug: 'x' },
      { id: 'b', slug: 'y' },
      { id: 'c', slug: 'z' },
    ]);
    const log = database.table<string, number>('log');
    await log.add('first');
    const before = await tags(database).toArray();

    await database.transaction('rw', database.tables, async (transaction) => {
      const rows = dexieRowTransaction(transaction, 'refused');
      const refused = rows.attempt(async (context) => {
        await tags(context).delete('a');
        await tags(context).update('b', { slug: 'x' });
        await tags(context).where('id').above('b').modify({ slug: 'y' });
        await tags(context).bulkAdd([{ id: 'd', slug: 'free' }]);
        await tags(context).where('id').aboveOrEqual('c').delete();
        await context.table('log').add('second');
        await context.table('log').clear();
        await context.table('log').add('third');
        throw new Error('refused');
      });
      await expect(refused).rejects.toThrow('refused');
    });

    expect(await tags(database).toArray()).toEqual(before);
    expect(await log.toArray()).toEqual(['first']);
  });

  it('refuses attempts that overlap', async () => {
    const database = await openDatabase();
    const overlap = database.transaction('rw', database.tables, async (transaction) => {
      const rows = dexieRowTransaction(transaction, 'refused');
      const put = (id: string) => (context: Transaction) => tags(context).put({ id, slug: id });
      await Promise.all([rows.attempt(put('a')), rows.attempt(put('b'))]);
    });
    await expect(overlap).rejects.toThrow('one after another');
    expect(await tags(database).count()).toBe(0);
  });

  it('refuses a database that cannot undo writes', async () => {
    const database = await openDatabase(() => undefined);
    await expect(pull(database, [tag('a', 1, 'x')])).rejects.toThrow('enableAttempts');
    expect(() => {
      enableAttempts(database);
    }).toThrow('before the database opens');
  });
});

describe('dexieRowRefusal', () => {
  it('takes no failure of the storage for a refused row', () => {
    const named = (name: string) => Object.assign(new Error(name), { name });
    const bulk = (...names: string[]) => new Dexie.BulkError('bulk', names.map(named));

    expect(dexieRowRefusal(named('ConstraintError'))).toBe('conflict');
    expect(dexieRowRefusal(bulk('ConstraintError', 'ConstraintError'))).toBe('conflict');
    expect(dexieRowRefusal(bulk('ConstraintError', 'QuotaExceededError'))).toBeUndefined();
    expect(dexieRowRefusal(bulk())).toBeUndefined();
    expect(dexieRowRefusal(named('QuotaExceededError'))).toBeUndefined();
    expect(dexieRowRefusal(new StorageError('storage_closed', 'closed'))).toBeUndefined();
  });
});

it('adds the table to a database that an earlier version created', async () => {
  const options = { indexedDB: new IDBFactory(), IDBKeyRange };
  const earlier = new Dexie('partition', options);
  earlier.version(1).stores({ keyValues: 'key', records: 'id', schemaMetadata: 'key' });
  await earlier.table('keyValues').put({ key: 'kept', payload: '1' });
  earlier.close();

  const store = await openDexieStore('partition', options);
  expect(await store.keyValues.get('kept')).toBe(1);
  expect(await store.refusedRows.list()).toEqual([]);
  await store.close();
});
