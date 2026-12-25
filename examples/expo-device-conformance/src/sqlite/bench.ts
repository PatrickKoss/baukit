import { ignoreFailure } from '@baukit/async';
import { applyPulledRows, MAX_PAGE_SIZE, type RecordStore } from '@baukit/data-contracts';
import { ExpoSqliteStore } from '@baukit/data-contracts-expo-sqlite';
import * as SQLite from 'expo-sqlite';

import { assert, type ContractRecord } from './harness';

type Store = ExpoSqliteStore<ContractRecord>;
type Records = RecordStore<ContractRecord>;
type Write = (records: Records, rows: readonly ContractRecord[]) => Promise<void>;

const DATABASE_NAME = 'baukit-bench.db';
const ROW_COUNTS = [5_000, 38_000] as const;
const CHANGED_PERCENTAGES = [0, 2, 100] as const;
const PULL_PAGE = 500;
const PREFIX = 'item:';
const NOTE = 'lorem ipsum dolor sit amet '.repeat(8);

export interface BenchResult {
  readonly name: string;
  readonly rows: number;
  readonly milliseconds: number;
}

function row(index: number, version: number): ContractRecord {
  return {
    id: `${PREFIX}${String(index).padStart(6, '0')}`,
    label: `Entry number ${String(index)}`,
    payload: { version, note: NOTE },
  };
}

function rowsWithChanges(count: number, percent: number): ContractRecord[] {
  return Array.from({ length: count }, (_, index) => row(index, index % 100 < percent ? 1 : 0));
}

function pagesOf(rows: readonly ContractRecord[]): (readonly ContractRecord[])[] {
  return Array.from({ length: Math.ceil(rows.length / PULL_PAGE) }, (_, index) =>
    rows.slice(index * PULL_PAGE, (index + 1) * PULL_PAGE),
  );
}

const oneByOne: Write = async (records, rows) => {
  for (const record of rows) await records.put(record);
};

const together: Write = (records, rows) => records.putMany(rows);

async function firstLoad(store: Store, rows: readonly ContractRecord[], write: Write) {
  for (const page of pagesOf(rows)) {
    await store.withTransaction(({ records }) => write(records, page));
  }
}

async function pull(store: Store, rows: readonly ContractRecord[]): Promise<void> {
  for (const page of pagesOf(rows)) {
    const contents = new Map(page.map((content) => [content.id, content]));
    await store.withTransaction(async (transaction) => {
      await applyPulledRows({
        transaction,
        rows: page.map((content) => ({
          type: 'item',
          id: content.id,
          revision: 1,
          content: { ...content },
        })),
        pullCompleted: true,
        appVersion: '1',
        applyRow: async ({ records }, { id }) => {
          const content = contents.get(id);
          if (content !== undefined) await records.put(content);
        },
      });
    });
  }
}

async function swap(store: Store, rows: readonly ContractRecord[], write: Write): Promise<void> {
  await store.withTransaction(async ({ records }) => {
    const changed = new Map(rows.map((record) => [record.id, record]));
    const gone: string[] = [];
    let cursor: string | null = null;
    do {
      const page = await records.list({ cursor, limit: MAX_PAGE_SIZE, prefix: PREFIX });
      for (const local of page.items) {
        const remote = changed.get(local.id);
        if (remote === undefined) gone.push(local.id);
        else if (JSON.stringify(remote) === JSON.stringify(local)) changed.delete(local.id);
      }
      cursor = page.nextCursor;
    } while (cursor !== null);
    await write(records, [...changed.values()]);
    await records.deleteMany(gone);
  });
}

async function inFreshDatabase(run: (store: Store) => Promise<number>): Promise<number> {
  await ignoreFailure(SQLite.deleteDatabaseAsync(DATABASE_NAME), 'the database may not exist');
  const database = await SQLite.openDatabaseAsync(DATABASE_NAME);
  try {
    const store = new ExpoSqliteStore<ContractRecord>(database, 'bench');
    await store.initialize();
    return await run(store);
  } finally {
    await database.closeAsync();
  }
}

/** Times loads and full resync swaps, each once in a new database, and reports every result. */
export async function runBench(report: (result: BenchResult) => void): Promise<void> {
  const measure = async (
    name: string,
    before: readonly ContractRecord[],
    after: readonly ContractRecord[],
    work: (store: Store) => Promise<void>,
  ): Promise<void> => {
    const milliseconds = await inFreshDatabase(async (store) => {
      await store.withTransaction(({ records }) => records.putMany(before));
      const start = performance.now();
      await work(store);
      const elapsed = performance.now() - start;
      const last = after.at(-1);
      const stored = last === undefined ? undefined : await store.records.get(last.id);
      assert(JSON.stringify(stored) === JSON.stringify(last), `${name} lost the last row`);
      return Math.round(elapsed);
    });
    report({ name, rows: after.length, milliseconds });
  };

  for (const count of ROW_COUNTS) {
    const rows = rowsWithChanges(count, 0);
    await measure('first load, put', [], rows, (store) => firstLoad(store, rows, oneByOne));
    await measure('first load, putMany', [], rows, (store) => firstLoad(store, rows, together));
    await measure('applyPulledRows', [], rows, (store) => pull(store, rows));
    for (const percent of CHANGED_PERCENTAGES) {
      const next = rowsWithChanges(count, percent);
      const name = `swap, ${String(percent)} % changed`;
      await measure(`${name}, put`, rows, next, (store) => swap(store, next, oneByOne));
      await measure(`${name}, putMany`, rows, next, (store) => swap(store, next, together));
    }
  }
}
