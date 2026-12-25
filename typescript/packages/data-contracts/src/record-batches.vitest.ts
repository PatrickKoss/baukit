import { describe, expect, it } from 'vitest';

import {
  type ContractStoreFactory,
  type ContractTestRecord,
  RECORDS,
} from './contract-records.vitest.js';
import {
  MAX_PAGE_SIZE,
  type RecordStore,
  type ReentrantStorageTransaction,
  type TransactionalStorageStore,
} from './contracts.js';

type Records = RecordStore<ContractTestRecord>;
type MakeStore = ContractStoreFactory<TransactionalStorageStore<ContractTestRecord>>;
type Context = ReentrantStorageTransaction<ContractTestRecord>;

/** More rows than SQLite takes variables in one statement, 32766 by default. */
const MANY_ROWS = 33_000;
const WITHOUT_ID: ContractTestRecord = { id: '', label: 'no ID', payload: null };

function row(id: string, label = id): ContractTestRecord {
  return { id, label, payload: null };
}

function manyRows(label?: string): ContractTestRecord[] {
  return Array.from({ length: MANY_ROWS }, (_, index) =>
    row(`many:${String(index).padStart(5, '0')}`, label),
  );
}

async function allRows(store: Records, prefix?: string, limit = MAX_PAGE_SIZE) {
  const rows: ContractTestRecord[] = [];
  let cursor: string | null = null;
  do {
    const page = await store.list({ cursor, limit, ...(prefix === undefined ? {} : { prefix }) });
    rows.push(...page.items);
    cursor = page.nextCursor;
  } while (cursor !== null);
  return rows;
}

async function idsOf(store: Records, prefix?: string, limit?: number): Promise<string[]> {
  return (await allRows(store, prefix, limit)).map(({ id }) => id);
}

/** Registers `putMany`, `deleteMany` and the prefix of `list`. */
export function describeRecordBatchContract(makeStore: ContractStoreFactory<Records>): void {
  describe('RecordStore batch contract', () => {
    describeBatchCases(makeStore);
  });
  describe('RecordStore prefix contract', () => {
    describePrefixCases(makeStore);
  });
}

function describeBatchCases(makeStore: ContractStoreFactory<Records>): void {
  it('inserts, replaces and deletes many records', async () => {
    const store = await makeStore();
    await store.put(RECORDS.first);
    const replaced = { ...RECORDS.first, label: 'replaced' };
    await store.putMany([RECORDS.third, replaced, RECORDS.second]);
    expect(await allRows(store)).toEqual([replaced, RECORDS.second, RECORDS.third]);

    await store.deleteMany([RECORDS.third.id, 'missing', RECORDS.first.id]);
    expect(await allRows(store)).toEqual([RECORDS.second]);
  });

  it('writes nothing for an empty list', async () => {
    const store = await makeStore();
    await store.put(RECORDS.first);
    await expect(store.putMany([])).resolves.toBeUndefined();
    await expect(store.deleteMany([])).resolves.toBeUndefined();
    expect(await allRows(store)).toEqual([RECORDS.first]);
  });

  it('keeps the last record when an ID comes twice', async () => {
    const store = await makeStore();
    await store.putMany([row('a', 'old'), row('b'), row('a', 'new')]);
    expect(await allRows(store)).toEqual([row('a', 'new'), row('b')]);
    await store.deleteMany(['a', 'a']);
    expect(await idsOf(store)).toEqual(['b']);
  });

  it('writes no record when one of them has no ID', async () => {
    const store = await makeStore();
    await store.put(RECORDS.first);
    const replaced = { ...RECORDS.first, label: 'replaced' };
    await expect(store.putMany([replaced, WITHOUT_ID, RECORDS.second])).rejects.toThrow(TypeError);
    expect(await allRows(store)).toEqual([RECORDS.first]);
  });

  it('does not share the records with the caller', async () => {
    const store = await makeStore();
    const payload = { text: 'before' };
    await store.putMany([{ ...RECORDS.first, payload }]);
    payload.text = 'after';
    expect((await store.get(RECORDS.first.id))?.payload).toEqual({ text: 'before' });
  });

  it('takes more records than a SQLite statement has variables', async () => {
    const store = await makeStore();
    await store.put(RECORDS.first);
    await store.putMany(manyRows());
    await store.putMany(manyRows('replaced'));
    const rows = await allRows(store, 'many:');
    expect(rows).toHaveLength(MANY_ROWS);
    expect(rows.every(({ label }) => label === 'replaced')).toBe(true);
    await store.deleteMany(rows.map(({ id }) => id));
    expect(await allRows(store)).toEqual([RECORDS.first]);
  }, 60_000);
}

function describePrefixCases(makeStore: ContractStoreFactory<Records>): void {
  it('lists only IDs that start with the exact prefix, in the order of all IDs', async () => {
    const store = await makeStore();
    const inside = ['note:', 'note:1', 'note:2', 'note:\uffffz', 'note:😀'];
    const outside = ['Note:3', 'not', 'note', 'note;', 'noteX1', 'other', 'tag:1'];
    await store.putMany([...outside, ...inside].map((id) => row(id)));

    expect((await idsOf(store, 'note:')).sort()).toEqual([...inside].sort());
    const inOrder = (await idsOf(store)).filter((id) => id.startsWith('note:'));
    expect(await idsOf(store, 'note:', 2)).toEqual(inOrder);
    for (const wildcard of ['note%', 'note_', 'note*', 'missing']) {
      expect(await idsOf(store, wildcard), wildcard).toEqual([]);
    }
    expect(await idsOf(store, '')).toHaveLength(inside.length + outside.length);
  });

  it('lists a prefix that ends with the last character', async () => {
    const store = await makeStore();
    const last = '\u{10ffff}';
    await store.putMany([row('a'), row(`a${last}`), row(`a${last}1`), row('b'), row(last)]);
    expect(await idsOf(store, `a${last}`)).toEqual([`a${last}`, `a${last}1`]);
    expect(await idsOf(store, last)).toEqual([last]);
    await store.putMany([row('a\ud7ff1'), row('a\ue000')]);
    expect(await idsOf(store, 'a\ud7ff')).toEqual(['a\ud7ff1']);
  });

  it('rejects a cursor of another prefix', async () => {
    const store = await makeStore();
    await store.putMany([row('a:1'), row('a:2'), row('b:1'), row('b:2')]);
    const { nextCursor } = await store.list({ limit: 1, prefix: 'a:' });
    expect(nextCursor).not.toBeNull();
    await expect(store.list({ cursor: nextCursor, prefix: 'b:' })).rejects.toThrow(TypeError);
  });
}

/** Registers what `putMany` and `deleteMany` do inside a transaction and an attempt. */
export function describeRecordBatchTransactionCases(makeStore: MakeStore): void {
  const change = async ({ records }: Context): Promise<void> => {
    await records.putMany([{ ...RECORDS.first, label: 'replaced' }, RECORDS.second]);
    await records.deleteMany([RECORDS.third.id, RECORDS.second.id]);
    await records.putMany(manyRows());
  };

  it('undoes batches with their attempt and with their transaction', async () => {
    const store = await makeStore();
    await store.records.putMany([RECORDS.first, RECORDS.third]);
    const failing = async (context: Context): Promise<void> => {
      await change(context);
      throw new Error('undo');
    };
    await store.withTransaction(async (transaction) => {
      await expect(transaction.attempt(failing)).rejects.toThrow('undo');
      expect(await allRows(transaction.records)).toEqual([RECORDS.first, RECORDS.third]);
      await transaction.records.put(RECORDS.before);
    });
    await expect(store.withTransaction(failing)).rejects.toThrow('undo');
    expect(await allRows(store.records)).toEqual([RECORDS.before, RECORDS.first, RECORDS.third]);
  }, 60_000);

  it('commits batches of an attempt that resolves', async () => {
    const store = await makeStore();
    await store.records.putMany([RECORDS.first, RECORDS.third]);
    await store.withTransaction((transaction) => transaction.attempt(change));
    expect(await store.records.get(RECORDS.first.id)).toMatchObject({ label: 'replaced' });
    expect(await store.records.get(RECORDS.third.id)).toBeUndefined();
    expect(await allRows(store.records, 'many:')).toHaveLength(MANY_ROWS);
  }, 60_000);

  it('takes batches that a transaction starts together', async () => {
    const store = await makeStore();
    await store.withTransaction(async ({ records }) => {
      await records.put(RECORDS.first);
      await Promise.all([
        records.putMany([RECORDS.second, RECORDS.third]),
        records.deleteMany([RECORDS.first.id]),
        records.put(RECORDS.before),
      ]);
    });
    expect(await allRows(store.records)).toEqual([RECORDS.before, RECORDS.second, RECORDS.third]);
  });
}
