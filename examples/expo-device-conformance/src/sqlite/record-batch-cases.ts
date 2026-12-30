import {
  MAX_PAGE_SIZE,
  type RecordStore,
  type ReentrantStorageTransaction,
} from '@baukit/data-contracts';

import {
  assert,
  assertDeep,
  expectReject,
  RECORDS,
  type Case,
  type CaseContext,
  type ContractRecord,
} from './harness';

type Records = RecordStore<ContractRecord>;

/** More rows than SQLite takes variables in one statement, 32766 by default. */
const MANY_ROWS = 33_000;

function row(id: string, label = id): ContractRecord {
  return { id, label, payload: null };
}

function manyRows(label?: string): ContractRecord[] {
  return Array.from({ length: MANY_ROWS }, (_, index) =>
    row(`many:${String(index).padStart(5, '0')}`, label),
  );
}

async function allRows(
  store: Records,
  prefix = '',
  limit = MAX_PAGE_SIZE,
): Promise<ContractRecord[]> {
  const rows: ContractRecord[] = [];
  let cursor: string | null = null;
  do {
    const page = await store.list({ cursor, limit, prefix });
    rows.push(...page.items);
    cursor = page.nextCursor;
  } while (cursor !== null);
  return rows;
}

async function idsOf(store: Records, prefix?: string, limit?: number): Promise<string[]> {
  return (await allRows(store, prefix, limit)).map(({ id }) => id);
}

async function changeInBatches({
  records,
}: ReentrantStorageTransaction<ContractRecord>): Promise<void> {
  await records.putMany([{ ...RECORDS.first, label: 'replaced' }, RECORDS.second]);
  await records.deleteMany([RECORDS.third.id, RECORDS.second.id]);
  await records.putMany(manyRows());
}

const batchCases: readonly Case[] = [
  {
    name: 'record batches insert, replace and delete',
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const { records } = await makeStore();
      await records.put(RECORDS.first);
      const replaced = { ...RECORDS.first, label: 'replaced' };
      await records.putMany([RECORDS.third, replaced, RECORDS.second]);
      const all = [replaced, RECORDS.second, RECORDS.third];
      assertDeep(await allRows(records), all, 'putMany mismatch');
      await records.putMany([]);
      await records.deleteMany([]);
      assertDeep(await allRows(records), all, 'an empty batch changed records');
      await records.deleteMany([RECORDS.third.id, 'missing', RECORDS.first.id]);
      assertDeep(await allRows(records), [RECORDS.second], 'deleteMany mismatch');
    },
  },
  {
    name: 'the last record of an ID wins in a batch',
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const { records } = await makeStore();
      await records.putMany([row('a', 'old'), row('b'), row('a', 'new')]);
      assertDeep(await allRows(records), [row('a', 'new'), row('b')], 'wrong record won');
      await records.deleteMany(['a', 'a']);
      assertDeep(await idsOf(records), ['b'], 'repeated ID was not deleted');
    },
  },
  {
    name: 'a record without an ID stops the whole batch',
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const { records } = await makeStore();
      await records.put(RECORDS.first);
      const replaced = { ...RECORDS.first, label: 'replaced' };
      await expectReject(records.putMany([replaced, row(''), RECORDS.second]), 'missing ID');
      assertDeep(await allRows(records), [RECORDS.first], 'a part of the batch was stored');
    },
  },
  {
    name: 'a batch takes more records than a statement has variables',
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const { records } = await makeStore();
      await records.put(RECORDS.first);
      await records.putMany(manyRows());
      await records.putMany(manyRows('replaced'));
      const rows = await allRows(records, 'many:');
      assert(rows.length === MANY_ROWS, 'records of the batch are missing');
      assert(
        rows.every(({ label }) => label === 'replaced'),
        'the second batch did not replace every record',
      );
      await records.deleteMany(rows.map(({ id }) => id));
      assertDeep(await allRows(records), [RECORDS.first], 'deleteMany left records');
    },
  },
];

const prefixCases: readonly Case[] = [
  {
    name: 'record prefix is exact and keeps the order of all IDs',
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const { records } = await makeStore();
      const inside = ['note:', 'note:1', 'note:2', 'note:\uffffz', 'note:😀'];
      const outside = ['Note:3', 'not', 'note', 'note;', 'noteX1', 'other', 'tag:1'];
      await records.putMany([...outside, ...inside].map((id) => row(id)));
      const inOrder = (await idsOf(records)).filter((id) => id.startsWith('note:'));
      assert(inOrder.length === inside.length, 'records are missing');
      assertDeep(await idsOf(records, 'note:', 2), inOrder, 'prefix page mismatch');
      for (const wildcard of ['note%', 'note_', 'note*', 'missing']) {
        assertDeep(await idsOf(records, wildcard), [], `prefix ${wildcard} matched`);
      }
    },
  },
  {
    name: 'record prefix that ends with the last character',
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const { records } = await makeStore();
      const last = '\u{10ffff}';
      await records.putMany([row('a'), row(`a${last}`), row(`a${last}1`), row('b'), row(last)]);
      assertDeep(await idsOf(records, `a${last}`), [`a${last}`, `a${last}1`], 'prefix mismatch');
      assertDeep(await idsOf(records, last), [last], 'prefix without an end mismatch');
    },
  },
  {
    name: 'record cursor belongs to its prefix',
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const { records } = await makeStore();
      await records.putMany([row('a:1'), row('a:2'), row('b:1'), row('b:2')]);
      const { nextCursor } = await records.list({ limit: 1, prefix: 'a:' });
      assert(nextCursor !== null, 'first page did not return a cursor');
      await expectReject(records.list({ cursor: nextCursor, prefix: 'b:' }), 'foreign cursor');
    },
  },
];

const transactionCases: readonly Case[] = [
  {
    name: 'record batches are undone with their attempt and their transaction',
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      await store.records.putMany([RECORDS.first, RECORDS.third]);
      const failing = async (
        context: ReentrantStorageTransaction<ContractRecord>,
      ): Promise<void> => {
        await changeInBatches(context);
        throw new Error('undo');
      };
      await store.withTransaction(async (transaction) => {
        await expectReject(transaction.attempt(failing), 'attempt');
        assertDeep(
          await allRows(transaction.records),
          [RECORDS.first, RECORDS.third],
          'the attempt left writes',
        );
        await transaction.records.put(RECORDS.before);
      });
      await expectReject(store.withTransaction(failing), 'transaction');
      assertDeep(
        await allRows(store.records),
        [RECORDS.before, RECORDS.first, RECORDS.third],
        'the transaction left writes',
      );
    },
  },
  {
    name: 'record batches of a resolved attempt commit',
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      await store.records.putMany([RECORDS.first, RECORDS.third]);
      await store.withTransaction((transaction) => transaction.attempt(changeInBatches));
      assert((await store.records.get(RECORDS.third.id)) === undefined, 'deleted record is back');
      assert(
        (await allRows(store.records, 'many:')).length === MANY_ROWS,
        'records of the attempt are missing',
      );
    },
  },
  {
    name: 'record batches start together in a transaction',
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      await store.withTransaction(async ({ records }) => {
        await records.put(RECORDS.first);
        await Promise.all([
          records.putMany([RECORDS.second, RECORDS.third]),
          records.deleteMany([RECORDS.first.id]),
          records.put(RECORDS.before),
        ]);
      });
      assertDeep(
        await allRows(store.records),
        [RECORDS.before, RECORDS.second, RECORDS.third],
        'concurrent batches mismatch',
      );
    },
  },
];

export const recordBatchCases: readonly Case[] = [
  ...batchCases,
  ...prefixCases,
  ...transactionCases,
];
