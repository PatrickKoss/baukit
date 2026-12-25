import {
  type KeyValueStore,
  type MaybePromise,
  type OpenScopedPersistenceContext,
  type RecordStore,
  type RefusedRowStore,
  type ReentrantStorageTransaction,
  type SchemaMetadataStore,
  type ScopedPartitionStorage,
  type StoredRecord,
  type TransactionalStorageStore,
  normalizeStorageError,
} from '@baukit/data-contracts';

import { ScopedStatements } from './connection.js';
import { deleteExpoSqliteDatabase, type ExpoSqliteFiles } from './database-files.js';
import {
  type ExpoSqliteDatabase,
  QueuedDatabase,
  type SQLiteFileConnection,
  fileScope,
} from './queued-database.js';
import { RefusedRowStatements } from './refused-rows.js';
import {
  CREATE_ADAPTER_TABLES,
  KeyValueStatements,
  RecordStatements,
  SchemaMetadataStatements,
  type StatementScope,
  write,
} from './statements.js';
import { TransactionConnection } from './transaction-connection.js';
import { TransactionLevel } from './transaction-level.js';
import { TransactionScope } from './transaction-scope.js';

export type { ExpoSqliteDatabase } from './queued-database.js';
export { deleteExpoSqliteDatabase, type ExpoSqliteFiles } from './database-files.js';
export {
  ExpoSqliteConnection,
  type ExpoSqliteConnectionOptions,
  type SqliteStatements,
  type SqliteTransaction,
} from './connection.js';
export { sqliteRowRefusal, sqliteRowTransaction } from './refused-rows.js';

const alwaysAvailable = (): void => undefined;

/**
 * A namespaced Expo SQLite implementation of Baukit's provider-neutral RecordStore.
 * Statements share one queue with every adapter store that uses the same database file.
 */
export class SqliteRecordStore<T extends StoredRecord> extends RecordStatements<T> {
  public constructor(database: SQLiteFileConnection, namespace: string) {
    super(fileScope(database, alwaysAvailable), namespace);
  }
}

/** Namespaced key/value storage ordered with every adapter store on the same database file. */
export class SqliteKeyValueStore extends KeyValueStatements {
  public constructor(database: SQLiteFileConnection, namespace: string) {
    super(fileScope(database, alwaysAvailable), namespace);
  }
}

/** Namespaced schema metadata ordered with every adapter store on the same database file. */
export class SqliteSchemaMetadataStore extends SchemaMetadataStatements {
  public constructor(database: SQLiteFileConnection, namespace: string) {
    super(fileScope(database, alwaysAvailable), namespace);
  }
}

/** Namespaced store of refused rows, ordered with every adapter store on the same database file. */
export class SqliteRefusedRowStore extends RefusedRowStatements {
  public constructor(database: SQLiteFileConnection, namespace: string) {
    super(new ScopedStatements(fileScope(database, alwaysAvailable)), namespace);
  }
}

class ExpoSqliteTransaction<T extends StoredRecord> implements ReentrantStorageTransaction<T> {
  public readonly keyValues: KeyValueStatements;
  public readonly records: RecordStatements<T>;
  public readonly schemaMetadata: SchemaMetadataStatements;
  public readonly refusedRows: RefusedRowStatements;

  public constructor(
    private readonly level: TransactionLevel,
    private readonly namespace: string,
  ) {
    this.keyValues = new KeyValueStatements(level, namespace);
    this.records = new RecordStatements<T>(level, namespace);
    this.schemaMetadata = new SchemaMetadataStatements(level, namespace);
    this.refusedRows = new RefusedRowStatements(new ScopedStatements(level), namespace);
  }

  public async withTransaction<TResult>(
    operation: (context: ReentrantStorageTransaction<T>) => Promise<TResult> | TResult,
  ): Promise<TResult> {
    this.level.assertAvailable();
    try {
      return await operation(this);
    } catch (cause) {
      throw normalizeStorageError(cause);
    }
  }

  public attempt<TResult>(
    work: (context: ReentrantStorageTransaction<T>) => MaybePromise<TResult>,
  ): Promise<TResult> {
    return this.level.nest((nested) => work(new ExpoSqliteTransaction<T>(nested, this.namespace)));
  }
}

export interface ExpoSqliteStoreOptions {
  /** Close the supplied database when this adapter closes. Defaults to false. */
  readonly closeDatabase?: boolean;
}

/**
 * Complete namespaced adapter using Expo SQLite exclusive write transactions.
 * Root statements, transactions, and close run one at a time in call order, shared with every
 * adapter store on the same database file.
 */
export class ExpoSqliteStore<T extends StoredRecord> implements TransactionalStorageStore<T> {
  public readonly keyValues: KeyValueStore;
  public readonly records: RecordStore<T>;
  public readonly schemaMetadata: SchemaMetadataStore;
  public readonly refusedRows: RefusedRowStore;
  private readonly root: StatementScope;
  private readonly queued: QueuedDatabase;

  public constructor(
    database: ExpoSqliteDatabase,
    private readonly namespace: string,
    options: ExpoSqliteStoreOptions = {},
  ) {
    if (namespace.length === 0) {
      throw new TypeError('Storage namespace must not be empty.');
    }
    this.queued = new QueuedDatabase(database, options.closeDatabase === true);
    this.root = fileScope(database, () => {
      this.queued.assertOpen();
    });
    this.keyValues = new KeyValueStatements(this.root, namespace);
    this.records = new RecordStatements<T>(this.root, namespace);
    this.schemaMetadata = new SchemaMetadataStatements(this.root, namespace);
    this.refusedRows = new RefusedRowStatements(new ScopedStatements(this.root), namespace);
  }

  public async initialize(): Promise<void> {
    this.queued.assertOpen();
    await write(() => this.root.run((connection) => connection.execAsync(CREATE_ADAPTER_TABLES)));
  }

  public async withTransaction<TResult>(
    operation: (context: ReentrantStorageTransaction<T>) => Promise<TResult> | TResult,
  ): Promise<TResult> {
    this.queued.assertOpen();
    try {
      return await this.queued.enqueue(() => this.runExclusive(operation));
    } catch (cause) {
      throw normalizeStorageError(cause);
    }
  }

  /** Rejects new work, waits for accepted work, and settles every caller with one result. */
  public close(): Promise<void> {
    return this.queued.close();
  }

  private async runExclusive<TResult>(
    operation: (context: ReentrantStorageTransaction<T>) => Promise<TResult> | TResult,
  ): Promise<TResult> {
    let outcome: PromiseSettledResult<TResult> | undefined;
    try {
      await this.queued.database.withExclusiveTransactionAsync(async (connection) => {
        const root = new TransactionLevel(
          new TransactionScope(new TransactionConnection(connection)),
        );
        const work = root.complete((level) =>
          operation(new ExpoSqliteTransaction<T>(level, this.namespace)),
        );
        [outcome] = await Promise.allSettled([work]);
        if (outcome.status === 'rejected') {
          throw outcome.reason;
        }
      });
    } catch (cause) {
      throw outcome?.status === 'rejected' ? outcome.reason : cause;
    }
    if (outcome?.status !== 'fulfilled') {
      throw new Error('SQLite transaction completed without a callback result.');
    }
    return outcome.value;
  }
}

export interface ExpoSqlitePartitionStorageOptions<
  T extends StoredRecord,
> extends ExpoSqliteFiles<ExpoSqliteDatabase> {
  /** The namespace the lifecycle's `open` hook passes to `ExpoSqliteStore`. */
  readonly namespace: string;
  /** Defaults to `storeName` with the suffix `.db`. Must match the lifecycle's `open` hook. */
  readonly databaseName?: (context: OpenScopedPersistenceContext) => string;
  /** Counts the changes the server has not accepted, for example the entries of the outbox. */
  readonly countUnsentChanges: (store: ExpoSqliteStore<T>) => Promise<number>;
}

/** Lifecycle hooks that count unsent changes in closed `ExpoSqliteStore` files and delete them. */
export function expoSqlitePartitionStorage<T extends StoredRecord>(
  options: ExpoSqlitePartitionStorageOptions<T>,
): ScopedPartitionStorage {
  const databaseName = options.databaseName ?? (({ storeName }) => `${storeName}.db`);
  return {
    countUnsentChanges: async (context) => {
      const database = await options.openDatabase(databaseName(context));
      const store = new ExpoSqliteStore<T>(database, options.namespace, { closeDatabase: true });
      try {
        await store.initialize();
        return await options.countUnsentChanges(store);
      } finally {
        await store.close();
      }
    },
    erase: (context) => deleteExpoSqliteDatabase(options, databaseName(context)),
  };
}
