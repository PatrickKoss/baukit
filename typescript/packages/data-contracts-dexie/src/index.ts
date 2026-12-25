import {
  DEFAULT_PAGE_SIZE,
  MAX_PAGE_SIZE,
  type JsonValue,
  type KeyValueStore,
  type OpenScopedPersistenceContext,
  type Page,
  type PageOptions,
  type RecordStore,
  type ReentrantStorageTransaction,
  type SchemaMeta,
  type SchemaMetadataStore,
  type ScopedPartitionStorage,
  StorageError,
  type StoredRecord,
  type TransactionalStorageStore,
  normalizeStorageError,
} from '@baukit/data-contracts';
import {
  type Collection,
  Dexie,
  type DexieOptions,
  type Table,
  type Transaction as DexieDatabaseTransaction,
} from 'dexie';

import { attemptIn, enableAttempts } from './attempts.js';
import { prefixUpperBound } from './id-prefix.js';
import { insideTransaction, outsideZone, type RunOperation, write } from './operations.js';
import { abortingOnFailure, inOwnTransaction, type RunBatch } from './record-batches.js';
import {
  DEXIE_REFUSED_ROWS_SCHEMA,
  DexieRefusedRowStore,
  type RefusedRowRecord,
} from './refused-rows.js';

export { enableAttempts } from './attempts.js';
export {
  DEXIE_REFUSED_ROWS_SCHEMA,
  DexieRefusedRowStore,
  dexieRowRefusal,
  dexieRowTransaction,
  type RefusedRowRecord,
} from './refused-rows.js';

interface KeyValueRow {
  readonly key: string;
  readonly payload: string;
}

interface RecordRow {
  readonly id: string;
  readonly payload: string;
}

interface SchemaRow extends SchemaMeta {
  readonly key: 'schema';
}

interface Lifecycle {
  status: 'closed' | 'closing' | 'open';
}

const CURSOR_PREFIX = 'dexie1:';

class BaukitDexieDatabase extends Dexie {
  public readonly keyValues: Table<KeyValueRow, string>;
  public readonly records: Table<RecordRow, string>;
  public readonly schemaMetadata: Table<SchemaRow, string>;
  public readonly refusedRows: Table<RefusedRowRecord, [string, string]>;

  public constructor(name: string, options?: DexieOptions) {
    super(name, options);
    this.version(1).stores({
      keyValues: 'key',
      records: 'id',
      schemaMetadata: 'key',
    });
    this.version(2).stores({ refusedRows: DEXIE_REFUSED_ROWS_SCHEMA });
    this.keyValues = this.table('keyValues');
    this.records = this.table('records');
    this.schemaMetadata = this.table('schemaMetadata');
    this.refusedRows = this.table('refusedRows');
    enableAttempts(this);
  }
}

function assertOpen(lifecycle: Lifecycle): void {
  if (lifecycle.status !== 'open') {
    throw new StorageError('storage_closed', 'The storage adapter is closed.');
  }
}

/** Dexie implementation of the provider-neutral key/value contract. */
export class DexieKeyValueStore implements KeyValueStore {
  public constructor(
    private readonly table: Table<KeyValueRow, string>,
    private readonly assertAvailable: () => void,
    private readonly run: RunOperation = outsideZone,
  ) {}

  public async get(key: string): Promise<JsonValue | undefined> {
    this.assertAvailable();
    const row = await this.run(() => this.table.get(key));
    return row === undefined ? undefined : parseJson(row.payload, 'key/value');
  }

  public async set(key: string, value: JsonValue): Promise<void> {
    this.assertAvailable();
    await write(this.run, () =>
      this.table.put({ key, payload: serialize(value, 'Value') }).then(() => undefined),
    );
  }

  public async delete(key: string): Promise<void> {
    this.assertAvailable();
    await write(this.run, () => this.table.delete(key));
  }

  public async clear(): Promise<void> {
    this.assertAvailable();
    await write(this.run, () => this.table.clear());
  }

  public async clearPrefix(prefix: string): Promise<void> {
    this.assertAvailable();
    const upper = prefixUpperBound(prefix);
    const keys = this.table.where('key');
    const range =
      upper === undefined ? keys.aboveOrEqual(prefix) : keys.between(prefix, upper, true, false);
    await write(this.run, () => range.delete().then(() => undefined));
  }
}

/** Dexie implementation of ID-ordered record storage. */
export class DexieRecordStore<T extends StoredRecord> implements RecordStore<T> {
  public constructor(
    private readonly table: Table<RecordRow, string>,
    private readonly assertAvailable: () => void,
    private readonly run: RunOperation = outsideZone,
    private readonly runBatch: RunBatch = inOwnTransaction,
  ) {}

  public async put(record: T): Promise<void> {
    this.assertAvailable();
    const payload = serializeRecord(record);
    await write(this.run, () => this.table.put({ id: record.id, payload }).then(() => undefined));
  }

  public async putMany(records: readonly T[]): Promise<void> {
    this.assertAvailable();
    const payloads = new Map(records.map((record) => [record.id, serializeRecord(record)]));
    if (payloads.size === 0) return;
    const rows = Array.from(payloads, ([id, payload]) => ({ id, payload }));
    await this.writeBatch(() => this.table.bulkPut(rows));
  }

  public async get(id: string): Promise<T | undefined> {
    this.assertAvailable();
    const row = await this.run(() => this.table.get(id));
    return row === undefined ? undefined : (parseRecord(row.payload) as T);
  }

  public async delete(id: string): Promise<void> {
    this.assertAvailable();
    await write(this.run, () => this.table.delete(id));
  }

  public async deleteMany(ids: readonly string[]): Promise<void> {
    this.assertAvailable();
    if (ids.length === 0) return;
    await this.writeBatch(() => this.table.bulkDelete([...new Set(ids)]));
  }

  public async list(options: PageOptions = {}): Promise<Page<T>> {
    this.assertAvailable();
    const limit = pageLimit(options.limit);
    const prefix = options.prefix ?? '';
    const collection = this.idsFrom(prefix, decodeCursor(options.cursor, prefix));
    const rows = await this.run(() => collection.limit(limit + 1).toArray());
    const hasNext = rows.length > limit;
    const pageRows = rows.slice(0, limit);
    const last = pageRows.at(-1);
    return {
      items: pageRows.map((row) => parseRecord(row.payload) as T),
      nextCursor: hasNext && last !== undefined ? encodeCursor(last.id) : null,
    };
  }

  private idsFrom(prefix: string, afterId: string | undefined): Collection<RecordRow, string> {
    const ids = this.table.where('id');
    const upper = prefixUpperBound(prefix);
    if (upper !== undefined) {
      return ids.between(afterId ?? prefix, upper, afterId === undefined, false);
    }
    return afterId === undefined ? ids.aboveOrEqual(prefix) : ids.above(afterId);
  }

  private async writeBatch(operation: () => PromiseLike<unknown>): Promise<void> {
    try {
      await this.runBatch(this.table, operation);
    } catch (cause) {
      throw normalizeStorageError(cause);
    }
  }
}

/** Dexie implementation of portable schema metadata. */
export class DexieSchemaMetadataStore implements SchemaMetadataStore {
  public constructor(
    private readonly table: Table<SchemaRow, string>,
    private readonly assertAvailable: () => void,
    private readonly run: RunOperation = outsideZone,
  ) {}

  public async getSchemaMeta(): Promise<SchemaMeta | undefined> {
    this.assertAvailable();
    const row = await this.run(() => this.table.get('schema'));
    return row === undefined ? undefined : { name: row.name, version: row.version };
  }

  public async setSchemaMeta(metadata: SchemaMeta): Promise<void> {
    this.assertAvailable();
    validateSchemaMeta(metadata);
    await write(this.run, () =>
      this.table
        .put({ key: 'schema', name: metadata.name, version: metadata.version })
        .then(() => undefined),
    );
  }
}

class DexieTransaction<T extends StoredRecord> implements ReentrantStorageTransaction<T> {
  public readonly keyValues: DexieKeyValueStore;
  public readonly records: DexieRecordStore<T>;
  public readonly schemaMetadata: DexieSchemaMetadataStore;
  public readonly refusedRows: DexieRefusedRowStore;
  private active = true;

  public constructor(private readonly transaction: DexieDatabaseTransaction) {
    const assertActive = (): void => {
      if (!this.active) {
        throw new StorageError('storage_closed', 'The transaction context is no longer active.');
      }
    };
    this.keyValues = new DexieKeyValueStore(
      transaction.table<KeyValueRow, string>('keyValues'),
      assertActive,
      insideTransaction,
    );
    this.records = new DexieRecordStore<T>(
      transaction.table<RecordRow, string>('records'),
      assertActive,
      insideTransaction,
      abortingOnFailure(transaction),
    );
    this.schemaMetadata = new DexieSchemaMetadataStore(
      transaction.table<SchemaRow, string>('schemaMetadata'),
      assertActive,
      insideTransaction,
    );
    this.refusedRows = new DexieRefusedRowStore(
      transaction.table<RefusedRowRecord, [string, string]>('refusedRows'),
      assertActive,
      insideTransaction,
    );
  }

  public async withTransaction<TResult>(
    operation: (context: ReentrantStorageTransaction<T>) => Promise<TResult> | TResult,
  ): Promise<TResult> {
    if (!this.active) {
      throw new StorageError('storage_closed', 'The transaction context is no longer active.');
    }
    try {
      return await operation(this);
    } catch (cause) {
      throw normalizeStorageError(cause);
    }
  }

  public attempt<TResult>(
    work: (context: ReentrantStorageTransaction<T>) => Promise<TResult> | TResult,
  ): Promise<TResult> {
    return attemptIn(this.transaction, () => this.withTransaction(work));
  }

  public finish(): void {
    this.active = false;
  }
}

export interface OpenDexieStoreOptions {
  readonly indexedDB?: DexieOptions['indexedDB'];
  readonly IDBKeyRange?: DexieOptions['IDBKeyRange'];
}

function dexieOptions(options: OpenDexieStoreOptions): DexieOptions {
  return {
    ...(options.indexedDB === undefined ? {} : { indexedDB: options.indexedDB }),
    ...(options.IDBKeyRange === undefined ? {} : { IDBKeyRange: options.IDBKeyRange }),
  };
}

/** Complete Dexie 4.x adapter for Baukit's base storage contracts. */
export class DexieStore<T extends StoredRecord> implements TransactionalStorageStore<T> {
  public readonly keyValues: DexieKeyValueStore;
  public readonly records: DexieRecordStore<T>;
  public readonly schemaMetadata: DexieSchemaMetadataStore;
  public readonly refusedRows: DexieRefusedRowStore;
  private readonly lifecycle: Lifecycle = { status: 'open' };
  private transactionTail: Promise<void> = Promise.resolve();

  private constructor(private readonly database: BaukitDexieDatabase) {
    const assertAvailable = (): void => {
      assertOpen(this.lifecycle);
    };
    this.keyValues = new DexieKeyValueStore(database.keyValues, assertAvailable);
    this.records = new DexieRecordStore<T>(database.records, assertAvailable);
    this.schemaMetadata = new DexieSchemaMetadataStore(database.schemaMetadata, assertAvailable);
    this.refusedRows = new DexieRefusedRowStore(database.refusedRows, assertAvailable);
  }

  public static async open<TRecord extends StoredRecord>(
    databaseName: string,
    options: OpenDexieStoreOptions = {},
  ): Promise<DexieStore<TRecord>> {
    if (databaseName.length === 0) {
      throw new TypeError('Database name must not be empty.');
    }
    const database = new BaukitDexieDatabase(databaseName, dexieOptions(options));
    try {
      await database.open();
      return new DexieStore<TRecord>(database);
    } catch (cause) {
      database.close();
      throw normalizeStorageError(cause);
    }
  }

  public async withTransaction<TResult>(
    operation: (context: ReentrantStorageTransaction<T>) => Promise<TResult> | TResult,
  ): Promise<TResult> {
    assertOpen(this.lifecycle);
    const previous = this.transactionTail;
    let release = (): void => undefined;
    this.transactionTail = new Promise<void>((resolve) => {
      release = resolve;
    });
    await previous;

    try {
      assertOpen(this.lifecycle);
      return await this.database.transaction('rw!', this.database.tables, async (transaction) => {
        const context = new DexieTransaction<T>(transaction);
        try {
          return await operation(context);
        } finally {
          context.finish();
        }
      });
    } catch (cause) {
      throw normalizeStorageError(cause);
    } finally {
      release();
    }
  }

  public async close(): Promise<void> {
    if (this.lifecycle.status === 'closed') {
      return;
    }
    this.lifecycle.status = 'closing';
    await this.transactionTail;
    this.database.close();
    this.lifecycle.status = 'closed';
  }
}

/** Opens a Dexie-backed store and closes it if initialization fails. */
export async function openDexieStore<T extends StoredRecord>(
  databaseName: string,
  options: OpenDexieStoreOptions = {},
): Promise<DexieStore<T>> {
  return DexieStore.open<T>(databaseName, options);
}

export interface DexiePartitionStorageOptions<
  T extends StoredRecord,
> extends OpenDexieStoreOptions {
  /** Defaults to `storeName`. Must return the name the lifecycle's `open` hook uses. */
  readonly databaseName?: (context: OpenScopedPersistenceContext) => string;
  /** Counts the changes the server has not accepted, for example the entries of the outbox. */
  readonly countUnsentChanges: (store: DexieStore<T>) => Promise<number>;
}

/** Lifecycle hooks that count unsent changes in closed `DexieStore` databases and delete them. */
export function dexiePartitionStorage<T extends StoredRecord>(
  options: DexiePartitionStorageOptions<T>,
): ScopedPartitionStorage {
  const databaseName = options.databaseName ?? (({ storeName }) => storeName);
  return {
    countUnsentChanges: async (context) => {
      const store = await openDexieStore<T>(databaseName(context), options);
      try {
        return await options.countUnsentChanges(store);
      } finally {
        await store.close();
      }
    },
    erase: (context) => new Dexie(databaseName(context), dexieOptions(options)).delete(),
  };
}

function pageLimit(requested: number | undefined): number {
  const limit = requested ?? DEFAULT_PAGE_SIZE;
  if (!Number.isInteger(limit) || limit < 1 || limit > MAX_PAGE_SIZE) {
    throw new RangeError(`Page limit must be an integer from 1 to ${String(MAX_PAGE_SIZE)}.`);
  }
  return limit;
}

function encodeCursor(id: string): string {
  return `${CURSOR_PREFIX}${encodeURIComponent(id)}`;
}

function decodeCursor(cursor: string | null | undefined, prefix: string): string | undefined {
  if (cursor === undefined || cursor === null) {
    return undefined;
  }
  if (!cursor.startsWith(CURSOR_PREFIX)) {
    throw new TypeError('Invalid record cursor.');
  }
  const id = decodeId(cursor.slice(CURSOR_PREFIX.length));
  if (!id.startsWith(prefix)) {
    throw new TypeError('The record cursor belongs to another prefix.');
  }
  return id;
}

function decodeId(encoded: string): string {
  try {
    return decodeURIComponent(encoded);
  } catch (cause) {
    throw new TypeError('Invalid record cursor.', { cause });
  }
}

function serializeRecord(record: StoredRecord): string {
  if (record.id.length === 0) {
    throw new TypeError('Record id must not be empty.');
  }
  return serialize(record, 'Record');
}

function serialize(value: unknown, kind: string): string {
  try {
    const payload = JSON.stringify(value);
    return payload;
  } catch (cause) {
    throw new TypeError(`${kind} must be JSON serializable.`, { cause });
  }
}

function parseJson(payload: string, kind: string): JsonValue {
  try {
    return JSON.parse(payload) as JsonValue;
  } catch (cause) {
    throw new TypeError(`The local database contains an invalid ${kind} value.`, { cause });
  }
}

function parseRecord(payload: string): StoredRecord {
  try {
    const value: unknown = JSON.parse(payload);
    if (
      typeof value !== 'object' ||
      value === null ||
      Array.isArray(value) ||
      typeof Reflect.get(value, 'id') !== 'string'
    ) {
      throw new TypeError('invalid record');
    }
    return value as StoredRecord;
  } catch (cause) {
    throw new TypeError('The local database contains an invalid record.', { cause });
  }
}

function validateSchemaMeta(metadata: SchemaMeta): void {
  if (metadata.name.length === 0) {
    throw new TypeError('Schema name must not be empty.');
  }
  if (!Number.isInteger(metadata.version) || metadata.version < 0) {
    throw new TypeError('Schema version must be a non-negative integer.');
  }
}
