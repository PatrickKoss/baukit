import { describe, expect, it } from 'vitest';

import type { ReentrantStorageTransaction, StoredRecord } from './contracts.js';
import { StorageError } from './contracts.js';
import { InMemoryStore } from './memory.js';
import {
  type ApplyPulledRowsOptions,
  applyPulledRows,
  countRefusedRows,
  hasExpiredRefusedRows,
  type PulledRow,
  REFUSED_ROW_MAX_AGE_MS,
  type RefusedRowReport,
  RowRefusedError,
} from './refused-rows.js';

interface Note extends StoredRecord {
  readonly time: number;
  readonly parent?: string;
  readonly slug?: string;
}

type Store = InMemoryStore<Note>;
type Options = ApplyPulledRowsOptions<ReentrantStorageTransaction<Note>>;

const NOW = 1_800_000_000_000;

function note(id: string, revision: number, fields: Omit<Note, 'id' | 'time'> = {}): PulledRow {
  return { type: 'note', id, revision, content: { id, time: revision, ...fields } };
}

async function put(context: ReentrantStorageTransaction<Note>, row: PulledRow): Promise<void> {
  if (row.type !== 'note') throw new RowRefusedError('unknown_type');
  const next = row.content as { id: string; time: number; parent?: string; slug?: string };
  const { items } = await context.records.list();
  if (next.time < (items.find(({ id }) => id === next.id)?.time ?? 0)) return;
  if (next.parent !== undefined && !items.some(({ id }) => id === next.parent)) {
    throw new RowRefusedError('missing_reference');
  }
  if (next.slug !== undefined && items.some(({ id, slug }) => id !== next.id && slug === next.slug))
    throw new RowRefusedError('conflict');
  await context.records.put(next);
}

async function release(context: ReentrantStorageTransaction<Note>, row: PulledRow): Promise<void> {
  const local = await context.records.get(row.id);
  if (local !== undefined) await context.records.put({ ...local, slug: `released:${row.id}` });
}

function pull(
  store: Store,
  rows: readonly PulledRow[],
  options: Partial<Options> = {},
): Promise<readonly RefusedRowReport[]> {
  return store.withTransaction((transaction) =>
    applyPulledRows({
      transaction,
      rows,
      pullCompleted: true,
      appVersion: '1.0.0',
      applyRow: put,
      releaseUniqueValues: release,
      now: NOW,
      ...options,
    }),
  );
}

async function ids(store: Store): Promise<string[]> {
  return (await store.records.list()).items.map(({ id }) => id);
}

async function slugs(store: Store): Promise<Record<string, string | undefined>> {
  return Object.fromEntries((await store.records.list()).items.map(({ id, slug }) => [id, slug]));
}

describe('applyPulledRows', () => {
  it('keeps a refused row with its raw content and reports only type, reason and count', async () => {
    const store = new InMemoryStore<Note>();
    const future = { type: 'future', id: 'secret', revision: 2, content: { text: 'private' } };
    const report = await pull(store, [note('a', 1), future, { ...future, id: 'b' }]);

    expect(report).toEqual([{ type: 'future', refusal: 'unknown_type', count: 2 }]);
    expect(await ids(store)).toEqual(['a']);
    expect(await store.refusedRows.get('future', 'secret')).toEqual({
      ...future,
      refusal: 'unknown_type',
      refusedAt: NOW,
      appVersion: '1.0.0',
    });
    expect(await countRefusedRows(store.refusedRows)).toEqual({
      count: 2,
      needsUpdate: 2,
      waiting: 0,
      byType: [{ type: 'future', count: 2 }],
    });
  });

  it('counts rows that wait for another row apart from rows that need a newer app', async () => {
    const store = new InMemoryStore<Note>();
    await pull(store, [
      note('a', 1, { slug: 'taken' }),
      note('b', 2, { slug: 'taken' }),
      note('c', 3, { parent: 'missing' }),
      { type: 'future', id: 'd', revision: 4, content: {} },
    ]);
    expect(await countRefusedRows(store.refusedRows)).toMatchObject({
      count: 3,
      needsUpdate: 1,
      waiting: 2,
    });
  });

  it('applies a chain of children that arrive before their parents', async () => {
    const store = new InMemoryStore<Note>();
    const rows = [note('c', 1, { parent: 'b' }), note('b', 2, { parent: 'a' }), note('a', 3)];
    expect(await pull(store, rows)).toEqual([]);
    expect(await ids(store)).toEqual(['a', 'b', 'c']);
  });

  it('tries kept rows again at the end of a pull and not on every page', async () => {
    const store = new InMemoryStore<Note>();
    let attempts = 0;
    const applyRow: Options['applyRow'] = (context, row) => {
      if (row.id === 'child') attempts += 1;
      return put(context, row);
    };
    await pull(store, [note('child', 1, { parent: 'p' })], { applyRow, pullCompleted: false });
    const afterFirstPage = attempts;
    await pull(store, [note('p', 2)], { applyRow, pullCompleted: false });
    expect(attempts).toBe(afterFirstPage);

    await pull(store, [], { applyRow });
    expect(await ids(store)).toEqual(['child', 'p']);
    expect(await store.refusedRows.list()).toEqual([]);
  });

  it('tries a row of an unknown type again only with another app version', async () => {
    const store = new InMemoryStore<Note>();
    const row = { type: 'future', id: 'f', revision: 1, content: { id: 'f', time: 1 } };
    await pull(store, [row]);
    const readsAll: Options['applyRow'] = (context, { content }) =>
      context.records.put(content as { id: string; time: number });

    await pull(store, [], { applyRow: readsAll });
    expect(await ids(store)).toEqual([]);
    await pull(store, [], { applyRow: readsAll, appVersion: '1.1.0' });
    expect(await ids(store)).toEqual(['f']);
  });

  it('keeps the newest revision and the time of its first refusal', async () => {
    const store = new InMemoryStore<Note>();
    const orphan = (revision: number) => note('child', revision, { parent: 'missing' });
    await pull(store, [orphan(5)]);
    expect(await pull(store, [orphan(5)], { now: NOW + 1 })).toEqual([]);
    expect(await store.refusedRows.list()).toMatchObject([{ revision: 5, refusedAt: NOW }]);

    await pull(store, [orphan(4)], { now: NOW + 2 });
    expect(await store.refusedRows.list()).toMatchObject([{ revision: 5 }]);
    expect(await pull(store, [orphan(6)], { now: NOW + 3 })).toHaveLength(1);
    expect(await store.refusedRows.list()).toMatchObject([{ revision: 6, refusedAt: NOW + 3 }]);
  });

  it('exchanges unique values between three rows', async () => {
    const store = new InMemoryStore<Note>();
    const start = [note('a', 1, { slug: 'x' }), note('b', 2, { slug: 'y' })];
    await pull(store, [...start, note('c', 3, { slug: 'z' })]);
    const moved = [note('a', 4, { slug: 'y' }), note('b', 5, { slug: 'z' })];
    expect(await pull(store, [...moved, note('c', 6, { slug: 'x' })])).toEqual([]);
    expect(await slugs(store)).toEqual({ a: 'y', b: 'z', c: 'x' });
  });

  it('leaves a row out of the exchange when a row outside of it holds the value', async () => {
    const store = new InMemoryStore<Note>();
    await pull(store, [
      note('a', 1, { slug: 'x' }),
      note('b', 2, { slug: 'y' }),
      note('taken', 3, { slug: 'z' }),
    ]);
    const report = await pull(store, [
      note('late', 4, { slug: 'z' }),
      note('a', 5, { slug: 'y' }),
      note('b', 6, { slug: 'x' }),
    ]);
    expect(report).toEqual([{ type: 'note', refusal: 'conflict', count: 1 }]);
    expect(await slugs(store)).toEqual({ a: 'y', b: 'x', taken: 'z' });
  });

  it('keeps conflicting rows and the local values without a way to release them', async () => {
    const store = new InMemoryStore<Note>();
    await pull(store, [note('a', 1, { slug: 'x' }), note('b', 2, { slug: 'y' })]);
    const swap = [note('a', 3, { slug: 'y' }), note('b', 4, { slug: 'x' })];
    const report = await store.withTransaction((transaction) =>
      applyPulledRows({
        transaction,
        rows: swap,
        pullCompleted: true,
        appVersion: '1.0.0',
        applyRow: put,
      }),
    );
    expect(report).toEqual([{ type: 'note', refusal: 'conflict', count: 2 }]);
    expect(await slugs(store)).toEqual({ a: 'x', b: 'y' });
  });

  it('undoes what a refused row wrote', async () => {
    const store = new InMemoryStore<Note>();
    await pull(store, [note('a', 1)], {
      applyRow: async (context) => {
        await context.records.put({ id: 'half', time: 1 });
        throw new RowRefusedError('invalid');
      },
    });
    expect(await ids(store)).toEqual([]);
  });

  it('maps errors of the database with refusalOf', async () => {
    const store = new InMemoryStore<Note>();
    const report = await pull(store, [note('a', 1)], {
      applyRow: () => Promise.reject(new Error('check failed')),
      refusalOf: (error) =>
        error instanceof Error && error.message === 'check failed' ? 'invalid' : undefined,
    });
    expect(report).toEqual([{ type: 'note', refusal: 'invalid', count: 1 }]);
  });

  it.each([
    ['a full disk', new StorageError('storage_quota_exceeded', 'disk full')],
    ['an unknown error', new TypeError('bug')],
  ])('rejects with %s and keeps nothing of the page', async (_, failure) => {
    const store = new InMemoryStore<Note>();
    const applyRow: Options['applyRow'] = (context, row) =>
      row.id === 'full' ? Promise.reject(failure) : put(context, row);
    const page = [note('a', 1), note('child', 2, { parent: 'none' }), note('full', 3)];

    await expect(pull(store, page, { applyRow, refusalOf: () => undefined })).rejects.toBe(failure);
    expect(await ids(store)).toEqual([]);
    expect(await store.refusedRows.list()).toEqual([]);
  });

  it('stops when the storage fails while rows exchange unique values', async () => {
    const store = new InMemoryStore<Note>();
    await pull(store, [note('a', 1, { slug: 'x' }), note('b', 2, { slug: 'y' })]);
    const failure = new StorageError('storage_quota_exceeded', 'disk full');
    const swap = [note('a', 3, { slug: 'y' }), note('b', 4, { slug: 'x' })];
    await expect(
      pull(store, swap, { releaseUniqueValues: () => Promise.reject(failure) }),
    ).rejects.toBe(failure);
    expect(await slugs(store)).toEqual({ a: 'x', b: 'y' });
  });
});

describe('hasExpiredRefusedRows', () => {
  it('asks for a full resync once a row is older than 90 days', async () => {
    const store = new InMemoryStore<Note>();
    expect(await hasExpiredRefusedRows(store.refusedRows)).toBe(false);
    await pull(store, [note('child', 1, { parent: 'missing' })]);
    const limit = NOW + REFUSED_ROW_MAX_AGE_MS;

    expect(await hasExpiredRefusedRows(store.refusedRows, limit)).toBe(false);
    expect(await hasExpiredRefusedRows(store.refusedRows, limit + 1)).toBe(true);
    expect(await hasExpiredRefusedRows(store.refusedRows, NOW + 11, 10)).toBe(true);
  });
});
