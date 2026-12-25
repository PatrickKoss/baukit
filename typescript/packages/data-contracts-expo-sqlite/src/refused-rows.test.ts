import {
  applyPulledRows,
  type PulledRow,
  RowRefusedError,
  StorageError,
} from '@baukit/data-contracts';
import { afterEach, describe, expect, it } from 'vitest';

import {
  ExpoSqliteConnection,
  type ExpoSqliteConnectionOptions,
  ExpoSqliteStore,
  SqliteRefusedRowStore,
  sqliteRowRefusal,
  sqliteRowTransaction,
  type SqliteTransaction,
} from './index.js';
import { NodeSqliteDatabase } from './testing.js';

const NAMESPACE = 'product';
const SCHEMA = `
  CREATE TABLE folders (id TEXT PRIMARY KEY);
  CREATE TABLE notes (
    id TEXT PRIMARY KEY,
    folder_id TEXT NOT NULL REFERENCES folders(id),
    slug TEXT NOT NULL UNIQUE,
    kind TEXT CHECK (kind IN ('text', 'list'))
  );`;

const databases: NodeSqliteDatabase[] = [];

async function openProduct(options?: ExpoSqliteConnectionOptions) {
  const database = new NodeSqliteDatabase();
  databases.push(database);
  const connection = new ExpoSqliteConnection(database, options);
  await connection.exec(SCHEMA);
  const refusedRows = new SqliteRefusedRowStore(database, NAMESPACE);
  await refusedRows.initialize();
  return { connection, refusedRows, database };
}

afterEach(async () => {
  await Promise.all(databases.splice(0).map((database) => database.closeAsync()));
});

function folder(id: string, revision: number): PulledRow {
  return { type: 'folder', id, revision, content: {} };
}

function note(id: string, revision: number, slug: string, kind = 'text'): PulledRow {
  return { type: 'note', id, revision, content: { folder: 'f', slug, kind } };
}

function field(content: unknown, name: string): string | null {
  const value: unknown =
    typeof content === 'object' && content !== null ? Reflect.get(content, name) : null;
  if (value !== null && typeof value !== 'string') throw new RowRefusedError('invalid');
  return value;
}

async function applyRow(context: SqliteTransaction, { type, id, content }: PulledRow) {
  if (type === 'folder') {
    await context.run('INSERT OR IGNORE INTO folders (id) VALUES (?)', id);
    return;
  }
  await context.run(
    'INSERT INTO notes (id, folder_id, slug, kind) VALUES (?, ?, ?, ?) ON CONFLICT(id) DO UPDATE SET folder_id = excluded.folder_id, slug = excluded.slug, kind = excluded.kind',
    id,
    field(content, 'folder'),
    field(content, 'slug'),
    field(content, 'kind'),
  );
}

function pull(connection: ExpoSqliteConnection, rows: readonly PulledRow[], pullCompleted = true) {
  return connection.transaction((transaction) =>
    applyPulledRows({
      transaction: sqliteRowTransaction(transaction, NAMESPACE),
      rows,
      pullCompleted,
      appVersion: '1.0.0',
      applyRow,
      refusalOf: sqliteRowRefusal,
      releaseUniqueValues: async (context, { id }) => {
        await context.run('UPDATE notes SET slug = ? WHERE id = ?', `released:${id}`, id);
      },
    }),
  );
}

function slugs(connection: ExpoSqliteConnection) {
  return connection.all('SELECT id, slug FROM notes ORDER BY id');
}

describe('applyPulledRows on a product connection', () => {
  it('applies a child whose parent comes on a later page', async () => {
    const { connection, refusedRows } = await openProduct();
    expect(await pull(connection, [note('a', 1, 'x')], false)).toEqual([
      { type: 'note', refusal: 'missing_reference', count: 1 },
    ]);
    expect(await refusedRows.list()).toMatchObject([{ id: 'a' }]);

    expect(await pull(connection, [folder('f', 2)])).toEqual([]);
    expect(await slugs(connection)).toEqual([{ id: 'a', slug: 'x' }]);
    expect(await refusedRows.list()).toEqual([]);
  });

  it('names the constraint that refused a row and stores the others', async () => {
    const { connection, refusedRows } = await openProduct();
    const report = await pull(connection, [
      folder('f', 1),
      note('a', 2, 'x'),
      note('b', 3, 'x'),
      note('c', 4, 'y', 'drawing'),
      note('d', 5, 'z'),
    ]);
    expect(report).toEqual([
      { type: 'note', refusal: 'conflict', count: 1 },
      { type: 'note', refusal: 'invalid', count: 1 },
    ]);
    expect(await slugs(connection)).toEqual([
      { id: 'a', slug: 'x' },
      { id: 'd', slug: 'z' },
    ]);
    expect((await refusedRows.list()).map(({ id }) => id)).toEqual(['b', 'c']);
  });

  it('swaps a unique value between two rows', async () => {
    const { connection, refusedRows } = await openProduct();
    await pull(connection, [folder('f', 1), note('a', 2, 'x'), note('b', 3, 'y')]);
    expect(await pull(connection, [note('a', 4, 'y'), note('b', 5, 'x')])).toEqual([]);
    expect(await slugs(connection)).toEqual([
      { id: 'a', slug: 'y' },
      { id: 'b', slug: 'x' },
    ]);
    expect(await refusedRows.list()).toEqual([]);
  });

  it('stops the pull and keeps nothing when the disk is full', async () => {
    const { connection, refusedRows, database } = await openProduct();
    await pull(connection, [folder('f', 1)]);
    const { page_count: pages } = (await connection.get<{ page_count: number }>(
      'PRAGMA page_count',
    )) ?? { page_count: 0 };
    await database.execAsync(`PRAGMA max_page_count = ${String(pages)}`);

    const large = 'x'.repeat(100_000);
    const page = [note('orphan', 2, 'x', 'drawing'), note('large', 3, large)];
    await expect(pull(connection, page)).rejects.toThrow('full');
    expect(await slugs(connection)).toEqual([]);
    expect(await refusedRows.list()).toEqual([]);
  });
});

describe('sqliteRowRefusal', () => {
  it('reads the cause of an error and takes no other failure for a refused row', () => {
    const constraint = new Error('Error code 19: UNIQUE constraint failed: notes.slug');
    expect(sqliteRowRefusal(new Error('runAsync was rejected', { cause: constraint }))).toBe(
      'conflict',
    );
    expect(sqliteRowRefusal(new Error('database or disk is full'))).toBeUndefined();
    expect(sqliteRowRefusal(new StorageError('storage_closed', 'closed'))).toBeUndefined();
    expect(sqliteRowRefusal('UNIQUE constraint failed')).toBeUndefined();
  });
});

it('adds the table to a file that an earlier version created', async () => {
  const database = new NodeSqliteDatabase();
  databases.push(database);
  const store = new ExpoSqliteStore(database, NAMESPACE);
  await store.initialize();
  await store.keyValues.set('kept', 1);
  await database.execAsync('DROP TABLE baukit_refused_rows');

  await store.initialize();
  expect(await store.keyValues.get('kept')).toBe(1);
  expect(await store.refusedRows.list()).toEqual([]);
});
