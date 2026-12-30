import {
  type ContractTestRecord,
  describeTransactionalStorageContract,
} from '@baukit/data-contracts/vitest';
import type { SQLiteBindParams, SQLiteRunResult, SQLiteVariadicBindParams } from 'expo-sqlite';
import { afterEach, describe, expect, it, vi } from 'vitest';

import {
  type ExpoSqliteDatabase,
  ExpoSqliteConnection,
  ExpoSqliteStore,
  type SqliteTransaction,
} from './index.js';
import { NodeSqliteDatabase } from './testing.js';

const CREATE_EVENTS = 'CREATE TABLE events (label TEXT NOT NULL)';
const FULL_DISK_PAGES = 10;
const TOO_LARGE_BYTES = 200_000;
const INSERT_EVENT = 'INSERT INTO events (label) VALUES (?)';

interface Hold {
  readonly promise: Promise<void>;
  readonly release: () => void;
}

/** What every connection to one file did, and which of its next calls wait or fail. */
class Script {
  public readonly events: string[] = [];
  private readonly holds = new Map<string, Hold>();
  private readonly failures = new Map<string, Error>();
  private readonly fullDisks = new Map<string, Error>();

  public constructor(private readonly latency: () => Promise<void> = () => Promise.resolve()) {}

  public hold(call: string): () => void {
    let release = (): void => undefined;
    const promise = new Promise<void>((resolve) => {
      release = resolve;
    });
    this.holds.set(call, { promise, release });
    return release;
  }

  public fail(call: string): Error {
    const failure = new Error(`${call} failed`);
    this.failures.set(call, failure);
    return failure;
  }

  /** The call fails because the disk is full, and SQLite has rolled the transaction back itself. */
  public fillDisk(call: string): Error {
    const failure = new Error('database or disk is full');
    this.fullDisks.set(call, failure);
    return failure;
  }

  public fullDisk(call: string): Error | undefined {
    return this.fullDisks.get(call);
  }

  public releaseAll(): void {
    for (const { release } of this.holds.values()) release();
  }

  public async record<TResult>(call: string, execute: () => Promise<TResult>): Promise<TResult> {
    try {
      await this.latency();
      await this.holds.get(call)?.promise;
      const failure = this.failures.get(call);
      if (failure !== undefined) throw failure;
      return await execute();
    } finally {
      this.events.push(call);
    }
  }
}

/** Runs exclusive transactions in the order `expo-sqlite` does, one awaited call at a time. */
class ScriptedDatabase extends NodeSqliteDatabase implements ExpoSqliteDatabase {
  public constructor(
    public readonly script: Script = new Script(),
    path?: string,
  ) {
    super(path);
  }

  public override execAsync(source: string): Promise<void> {
    return this.script.record(source, () => super.execAsync(source));
  }

  public override runAsync(source: string, params: SQLiteBindParams): Promise<SQLiteRunResult>;
  public override runAsync(
    source: string,
    ...params: SQLiteVariadicBindParams
  ): Promise<SQLiteRunResult>;
  public override runAsync(source: string, ...params: unknown[]): Promise<SQLiteRunResult> {
    const label = String(source === INSERT_EVENT ? params[0] : params[1]);
    return this.script.record(label, async () => {
      const fullDisk = this.script.fullDisk(label);
      if (fullDisk !== undefined) {
        await super.execAsync('ROLLBACK');
        throw fullDisk;
      }
      return super.runAsync(source, ...(params as SQLiteVariadicBindParams));
    });
  }

  public override async withExclusiveTransactionAsync(
    task: (transaction: ScriptedDatabase) => Promise<void>,
  ): Promise<void> {
    const transaction = new ScriptedDatabase(this.script, this.databasePath);
    let failure: { readonly cause: unknown } | undefined;
    try {
      await transaction.execAsync('BEGIN');
      await task(transaction);
      await transaction.execAsync('COMMIT');
    } catch (cause) {
      await transaction.execAsync('ROLLBACK');
      failure = { cause };
    } finally {
      await this.script.record('close', () => transaction.closeAsync());
    }
    if (failure !== undefined) throw failure.cause;
  }
}

type Write = (label: string) => Promise<unknown>;

interface Subject {
  readonly script: Script;
  readonly transaction: <TResult>(work: (write: Write) => Promise<TResult>) => Promise<TResult>;
  readonly stored: () => Promise<readonly string[]>;
}

interface Adapter {
  readonly name: string;
  readonly begin: string;
  readonly closes: readonly string[];
  readonly open: () => Promise<Subject>;
}

const databases: ScriptedDatabase[] = [];

function openDatabase(script = new Script()): ScriptedDatabase {
  const database = new ScriptedDatabase(script);
  databases.push(database);
  return database;
}

async function openStore(): Promise<Subject> {
  const database = openDatabase();
  const store = new ExpoSqliteStore(database, 'settlement');
  await store.initialize();
  database.script.events.splice(0);
  return {
    script: database.script,
    transaction: (work) =>
      store.withTransaction(({ records }) => work((label) => records.put({ id: label }))),
    stored: async () => (await store.records.list()).items.map(({ id }) => id),
  };
}

interface OpenConnection extends Subject {
  readonly connection: ExpoSqliteConnection;
}

async function openConnection(): Promise<OpenConnection> {
  const database = openDatabase();
  const connection = new ExpoSqliteConnection(database);
  await connection.exec(CREATE_EVENTS);
  database.script.events.splice(0);
  return {
    connection,
    script: database.script,
    transaction: (work) =>
      connection.transaction((transaction) =>
        work((label) => transaction.run(INSERT_EVENT, label)),
      ),
    stored: async () => {
      const rows = await connection.all<{ readonly label: string }>(
        'SELECT label FROM events ORDER BY label',
      );
      return rows.map(({ label }) => label);
    },
  };
}

const ADAPTERS: readonly Adapter[] = [
  { name: 'ExpoSqliteStore', begin: 'BEGIN', closes: ['close'], open: openStore },
  { name: 'ExpoSqliteConnection', begin: 'BEGIN IMMEDIATE', closes: [], open: openConnection },
];

function settle(): Promise<void> {
  return new Promise((resolve) => {
    setImmediate(resolve);
  });
}

function insert(transaction: SqliteTransaction, label: string): Promise<SQLiteRunResult> {
  return transaction.run(INSERT_EVENT, label);
}

/** The store names the full disk, and the connection passes on what SQLite said. */
async function expectFullDisk(transaction: Promise<unknown>, failure: Error): Promise<void> {
  const error: unknown = await transaction.catch((cause: unknown) => cause);
  const named = { code: 'storage_quota_exceeded', cause: failure };
  if (error !== failure) expect(error).toMatchObject(named);
}

afterEach(async () => {
  for (const { script } of databases) script.releaseAll();
  await settle();
  await Promise.allSettled(databases.splice(0).map((database) => database.closeAsync()));
});

describeTransactionalStorageContract(async () => {
  const store = new ExpoSqliteStore<ContractTestRecord>(openDatabase(new Script(settle)), 'slow');
  await store.initialize();
  return store;
});

describe.each(ADAPTERS)('$name transaction end', ({ begin, closes, open }) => {
  it('commits three statements that run at once', async () => {
    const { script, stored, transaction } = await open();
    const release = script.hold('b');

    const done = transaction((write) => Promise.all(['a', 'b', 'c'].map(write)));
    await settle();
    release();
    await done;

    expect(script.events).toEqual([begin, 'a', 'b', 'c', 'COMMIT', ...closes]);
    await expect(stored()).resolves.toEqual(['a', 'b', 'c']);
  });

  it('rolls back only after the statements that outlive a failed one', async () => {
    const { script, stored, transaction } = await open();
    const failure = script.fail('a');
    const releases = [script.hold('b'), script.hold('c')];

    const outcome = expect(
      transaction((write) => Promise.all(['a', 'b', 'c'].map(write))),
    ).rejects.toBe(failure);
    await settle();
    for (const release of releases) release();
    await outcome;
    await settle();

    await expect(stored()).resolves.toEqual([]);
    expect(script.events).toEqual([begin, 'a', 'b', 'c', 'ROLLBACK', ...closes]);
  });

  it('refuses a statement once the callback has settled', async () => {
    const { script, stored, transaction } = await open();
    const release = script.hold('COMMIT');
    let retained: Write = () => Promise.resolve();

    const done = transaction(async (write) => {
      retained = write;
      await write('a');
    });
    await settle();
    const late = expect(retained('late')).rejects.toMatchObject({ code: 'storage_closed' });
    release();
    await done;
    await late;

    await expect(stored()).resolves.toEqual(['a']);
  });

  it('commits a statement the callback started but did not await', async () => {
    const { script, stored, transaction } = await open();
    const release = script.hold('a');
    let started: Promise<unknown> = Promise.resolve();

    const done = transaction((write) => {
      started = write('a');
      return Promise.resolve('result');
    });
    await settle();
    release();

    await expect(done).resolves.toBe('result');
    await started;
    expect(script.events).toEqual([begin, 'a', 'COMMIT', ...closes]);
    await expect(stored()).resolves.toEqual(['a']);
  });

  it('rolls back and reports a statement that fails after the callback resolved', async () => {
    const { script, stored, transaction } = await open();
    const release = script.hold('b');
    const failure = script.fail('b');
    let started: Promise<unknown> = Promise.resolve();

    const outcome = expect(
      transaction(async (write) => {
        await write('a');
        started = expect(write('b')).rejects.toBe(failure);
      }),
    ).rejects.toBe(failure);
    await settle();
    release();
    await outcome;
    await started;

    await expect(stored()).resolves.toEqual([]);
    expect(script.events).toEqual([begin, 'a', 'b', 'ROLLBACK', ...closes]);
  });
});

describe.each(ADAPTERS)('$name transaction that SQLite rolled back itself', ({ open }) => {
  it('stores nothing from the statements that run at once with the failed one', async () => {
    const { script, stored, transaction } = await open();
    const failure = script.fillDisk('b');

    await expectFullDisk(
      transaction((write) => Promise.all(['a', 'b', 'c', 'd'].map(write))),
      failure,
    );

    await expect(stored()).resolves.toEqual([]);
  });

  it('refuses later statements and rejects with the failure the callback caught', async () => {
    const { script, stored, transaction } = await open();
    const failure = script.fillDisk('b');

    await expectFullDisk(
      transaction(async (write) => {
        await write('a');
        await expect(write('b')).rejects.toBe(failure);
        await expect(write('c')).rejects.toMatchObject({ code: 'storage_closed' });
      }),
      failure,
    );

    await expect(stored()).resolves.toEqual([]);
  });

  it('keeps going after a failed statement that left the transaction open', async () => {
    const { script, stored, transaction } = await open();
    const failure = script.fail('b');

    await transaction(async (write) => {
      await write('a');
      await expect(write('b')).rejects.toBe(failure);
      await write('c');
    });

    await expect(stored()).resolves.toEqual(['a', 'c']);
  });
});

describe('ExpoSqliteConnection transaction on a full disk', () => {
  it('stores nothing from the statements after the one that did not fit', async () => {
    const { connection, stored } = await openConnection();
    await connection.exec(`PRAGMA max_page_count = ${String(FULL_DISK_PAGES)}`);
    const tooLarge = 'x'.repeat(TOO_LARGE_BYTES);

    await expect(
      connection.transaction((transaction) =>
        Promise.all(['a', tooLarge, 'c'].map((label) => insert(transaction, label))),
      ),
    ).rejects.toThrow('full');

    await expect(stored()).resolves.toEqual([]);
  });
});

describe('ExpoSqliteConnection nested transaction that SQLite rolled back', () => {
  it('refuses the enclosing transaction too', async () => {
    const { connection, script, stored } = await openConnection();
    const failure = script.fillDisk('b');

    await expect(
      connection.transaction(async (transaction) => {
        await insert(transaction, 'a');
        await expect(transaction.transaction((inner) => insert(inner, 'b'))).rejects.toBe(failure);
        await expect(insert(transaction, 'c')).rejects.toMatchObject({ code: 'storage_closed' });
      }),
    ).rejects.toBe(failure);

    await expect(stored()).resolves.toEqual([]);
  });
});

describe('ExpoSqliteStore rollback failure', () => {
  it('still reports the error of the callback', async () => {
    const { script, transaction } = await openStore();
    script.fail('ROLLBACK');
    const failure = script.fail('a');

    await expect(transaction((write) => write('a'))).rejects.toBe(failure);
  });
});

describe('ExpoSqliteConnection nested transaction end', () => {
  it('stores nothing from a nested transaction that outlives a failed enclosing one', async () => {
    const { connection, script, stored } = await openConnection();
    const failure = new Error('outer failed');
    let nested: Promise<unknown> = Promise.resolve();

    const outer: Promise<unknown> = connection.transaction(async (transaction) => {
      nested = expect(
        transaction.transaction(async (inner) => {
          await insert(inner, 'a');
          await expect(outer).rejects.toBe(failure);
          await insert(inner, 'b');
        }),
      ).rejects.toMatchObject({ code: 'storage_closed' });
      await settle();
      throw failure;
    });
    await expect(outer).rejects.toBe(failure);
    await nested;

    await expect(stored()).resolves.toEqual([]);
    expect(script.events).toEqual([
      'BEGIN IMMEDIATE',
      'SAVEPOINT baukit_nested_1',
      'a',
      'ROLLBACK',
    ]);
  });

  it('rolls back when the callback resolves while a nested transaction is open', async () => {
    const { connection, script, stored } = await openConnection();
    const release = script.hold('a');
    let nested: Promise<unknown> = Promise.resolve();
    let callbackDone = false;

    const outcome = expect(
      connection.transaction(async (transaction) => {
        nested = expect(
          transaction.transaction((inner) => insert(inner, 'a')),
        ).rejects.toMatchObject({ code: 'storage_closed' });
        await settle();
        callbackDone = true;
      }),
    ).rejects.toThrow(TypeError);
    await vi.waitUntil(() => callbackDone);
    await settle();
    release();
    await outcome;
    await nested;

    await expect(stored()).resolves.toEqual([]);
    expect(script.events).toEqual([
      'BEGIN IMMEDIATE',
      'SAVEPOINT baukit_nested_1',
      'a',
      'ROLLBACK',
    ]);
  });

  it('keeps a running enclosing statement out of a nested rollback', async () => {
    const { connection, script, stored } = await openConnection();
    const release = script.hold('outer');

    const done = connection.transaction(async (transaction) => {
      const outer = insert(transaction, 'outer');
      const nested = expect(
        transaction.transaction(async (inner) => {
          await insert(inner, 'inner');
          throw new Error('inner failed');
        }),
      ).rejects.toThrow('inner failed');
      await settle();
      release();
      await Promise.all([outer, nested]);
    });
    await done;

    expect(script.events.slice(0, 3)).toEqual([
      'BEGIN IMMEDIATE',
      'outer',
      'SAVEPOINT baukit_nested_1',
    ]);
    await expect(stored()).resolves.toEqual(['outer']);
  });
});
