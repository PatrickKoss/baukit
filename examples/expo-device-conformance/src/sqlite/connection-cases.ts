import { ExpoSqliteConnection } from '@baukit/data-contracts-expo-sqlite';

import {
  assert,
  assertDeep,
  expectReject,
  hold,
  RECORDS,
  TRANSACTION_HOLD_MS,
  type Case,
  type CaseContext,
} from './harness';

const MAX_PAGES_AT_CURRENT_SIZE = 1;
const DEFAULT_MAX_PAGES = 1_073_741_823;
const TOO_LARGE_LENGTH = 2_000_000;
const RUNNING_LABELS = Array.from({ length: 20 }, (_, index) => `running-${String(index)}`);

export const connectionCases: readonly Case[] = [
  {
    name: "real SQLite raw connection keeps root statements out of another caller's transaction",
    run: async ({ database }: CaseContext): Promise<void> => {
      const connection = new ExpoSqliteConnection(database);
      await connection.exec('CREATE TABLE raw_events (label TEXT NOT NULL)');
      let entered: () => void = () => undefined;
      const transactionEntered = new Promise<void>((resolve) => {
        entered = resolve;
      });
      const transaction = connection.transaction(async (context) => {
        await context.run('INSERT INTO raw_events (label) VALUES (?)', 'transaction');
        entered();
        await hold(TRANSACTION_HOLD_MS);
        throw new Error('roll back');
      });
      await transactionEntered;
      const root = connection.run('INSERT INTO raw_events (label) VALUES (?)', 'root');
      await expectReject(transaction, 'rolled-back transaction');
      await root;
      assertDeep(
        await connection.all('SELECT label FROM raw_events ORDER BY rowid'),
        [{ label: 'root' }],
        "root write joined another caller's transaction",
      );
    },
  },
  {
    name: 'real SQLite raw connection enforces foreign keys inside transactions',
    run: async ({ database }: CaseContext): Promise<void> => {
      const connection = new ExpoSqliteConnection(database);
      await connection.exec(`CREATE TABLE raw_parents (id TEXT PRIMARY KEY NOT NULL);
CREATE TABLE raw_children (
  id TEXT PRIMARY KEY NOT NULL,
  parent_id TEXT NOT NULL REFERENCES raw_parents (id) ON DELETE CASCADE
);`);
      await expectReject(
        connection.transaction((context) =>
          context.run(
            'INSERT INTO raw_children (id, parent_id) VALUES (?, ?)',
            'orphan',
            'missing',
          ),
        ),
        'orphan insert inside a transaction',
      );
      await connection.transaction(async (context) => {
        await context.run('INSERT INTO raw_parents (id) VALUES (?)', 'parent');
        await context.run(
          'INSERT INTO raw_children (id, parent_id) VALUES (?, ?)',
          'child',
          'parent',
        );
        await context.run('DELETE FROM raw_parents WHERE id = ?', 'parent');
      });
      assertDeep(
        await connection.all('SELECT id FROM raw_children'),
        [],
        'ON DELETE CASCADE did not run inside a transaction',
      );
    },
  },
  {
    name: 'real SQLite raw connection rolls back schema changes',
    run: async ({ database }: CaseContext): Promise<void> => {
      const connection = new ExpoSqliteConnection(database);
      await connection.exec('CREATE TABLE raw_steps (label TEXT NOT NULL)');
      await expectReject(
        connection.transaction(async (context) => {
          await context.exec(
            'ALTER TABLE raw_steps ADD COLUMN rank INTEGER NOT NULL DEFAULT 0; CREATE TABLE raw_partial (id TEXT);',
          );
          await context.exec("INSERT INTO raw_missing (id) VALUES ('fails')");
        }),
        'failing migration step',
      );
      assertDeep(
        await connection.all("SELECT name FROM pragma_table_info('raw_steps') ORDER BY cid"),
        [{ name: 'label' }],
        'a failed step left a column behind',
      );
      assert(
        (await connection.get("SELECT name FROM sqlite_master WHERE name = 'raw_partial'")) ===
          undefined,
        'a failed step left a table behind',
      );
    },
  },
  {
    name: 'real SQLite raw connection nests transactions as savepoints',
    run: async ({ database }: CaseContext): Promise<void> => {
      const connection = new ExpoSqliteConnection(database);
      await connection.exec('CREATE TABLE raw_nested (label TEXT NOT NULL)');
      const insert = 'INSERT INTO raw_nested (label) VALUES (?)';
      const rows = () => connection.all('SELECT label FROM raw_nested ORDER BY rowid');
      let root: Promise<unknown> = Promise.resolve();
      await connection.transaction(async (context) => {
        await context.run(insert, 'outer');
        root = connection.run(insert, 'other caller');
        await expectReject(
          context.transaction(async (nested) => {
            await nested.run(insert, 'rolled back');
            await nested.exec(
              'ALTER TABLE raw_nested ADD COLUMN ghost TEXT; CREATE TABLE raw_nested_partial (id TEXT);',
            );
            throw new Error('inner failed');
          }),
          'failing nested transaction',
        );
        let entered: () => void = () => undefined;
        const nestedEntered = new Promise<void>((resolve) => {
          entered = resolve;
        });
        const kept = context.transaction(async (nested) => {
          await nested.transaction((inner) => inner.run(insert, 'released'));
          entered();
          await hold(TRANSACTION_HOLD_MS);
        });
        await nestedEntered;
        await expectReject(
          context.run(insert, 'outer while nested open'),
          'outer statement while a nested transaction is open',
        );
        await kept;
      });
      await root;
      assertDeep(
        await rows(),
        [{ label: 'outer' }, { label: 'released' }, { label: 'other caller' }],
        'nested transactions did not commit or roll back as savepoints',
      );
      assertDeep(
        await connection.all("SELECT name FROM pragma_table_info('raw_nested') ORDER BY cid"),
        [{ name: 'label' }],
        'a rolled-back nested transaction left a column behind',
      );
      await expectReject(
        connection.transaction(async (context) => {
          await context.transaction((nested) => nested.run(insert, 'released then rolled back'));
          throw new Error('outer failed');
        }),
        'failing outer transaction',
      );
      assertDeep((await rows()).length, 3, 'an outer rollback kept released nested work');
    },
  },
  {
    name: 'real SQLite raw connection and ExpoSqliteStore share one queue',
    run: async ({ database, makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      const connection = new ExpoSqliteConnection(database);
      await connection.exec('CREATE TABLE raw_shared (label TEXT NOT NULL)');
      let storeEntered: () => void = () => undefined;
      const storeHeld = new Promise<void>((resolve) => {
        storeEntered = resolve;
      });
      const storeTransaction = store.withTransaction(async (context) => {
        await context.records.put(RECORDS.first);
        storeEntered();
        await hold(TRANSACTION_HOLD_MS);
      });
      await storeHeld;
      await Promise.all([
        connection.run('INSERT INTO raw_shared (label) VALUES (?)', 'during store transaction'),
        storeTransaction,
      ]);
      let rawEntered: () => void = () => undefined;
      const rawHeld = new Promise<void>((resolve) => {
        rawEntered = resolve;
      });
      const rawTransaction = connection.transaction(async (context) => {
        await context.run('INSERT INTO raw_shared (label) VALUES (?)', 'rolled back');
        rawEntered();
        await hold(TRANSACTION_HOLD_MS);
        throw new Error('roll back');
      });
      await rawHeld;
      const storeWrite = store.records.put(RECORDS.second);
      await expectReject(rawTransaction, 'rolled-back raw transaction');
      await storeWrite;
      assertDeep(
        await connection.all('SELECT label FROM raw_shared ORDER BY rowid'),
        [{ label: 'during store transaction' }],
        'raw statements overlapped the store transaction',
      );
      assertDeep(
        await store.records.get(RECORDS.second.id),
        RECORDS.second,
        'store write joined the rolled-back raw transaction',
      );
    },
  },
  {
    name: 'real SQLite raw connection rolls back after its running statements',
    run: async ({ database }: CaseContext): Promise<void> => {
      const connection = new ExpoSqliteConnection(database);
      await connection.exec('CREATE TABLE raw_running (label TEXT NOT NULL)');
      const failure = new Error('roll back');
      const cause = await expectReject(
        connection.transaction((context) =>
          Promise.all([
            ...RUNNING_LABELS.map((label) =>
              context.run('INSERT INTO raw_running (label) VALUES (?)', label),
            ),
            Promise.reject(failure),
          ]),
        ),
        'failed concurrent transaction',
      );
      assert(cause === failure, 'callback error was replaced');
      await hold(TRANSACTION_HOLD_MS);
      assertDeep(
        await connection.all('SELECT label FROM raw_running'),
        [],
        'a statement ran after the rollback',
      );
    },
  },
  {
    name: 'real SQLite raw connection stores nothing after a full disk ended the transaction',
    run: async ({ database }: CaseContext): Promise<void> => {
      const connection = new ExpoSqliteConnection(database);
      await connection.exec('CREATE TABLE raw_full (label TEXT NOT NULL)');
      await connection.exec(`PRAGMA max_page_count = ${String(MAX_PAGES_AT_CURRENT_SIZE)}`);
      const labels = ['before', 'x'.repeat(TOO_LARGE_LENGTH), 'after'];
      await expectReject(
        connection.transaction((context) =>
          Promise.all(
            labels.map((label) => context.run('INSERT INTO raw_full (label) VALUES (?)', label)),
          ),
        ),
        'transaction on a full disk',
      );
      await connection.exec(`PRAGMA max_page_count = ${String(DEFAULT_MAX_PAGES)}`);
      assertDeep(
        await connection.all('SELECT label FROM raw_full'),
        [],
        'a statement was stored outside of its transaction',
      );
    },
  },
];
