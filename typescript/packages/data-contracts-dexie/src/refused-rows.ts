import type {
  MaybePromise,
  RefusedRow,
  RefusedRowStore,
  RowRefusal,
  RowTransaction,
} from '@baukit/data-contracts';
import { Dexie, type Table, type Transaction } from 'dexie';

import { attemptIn } from './attempts.js';
import { insideTransaction, outsideZone, type RunOperation, write } from './operations.js';

/** The Dexie index syntax of the table that holds `RefusedRowRecord`s. */
export const DEXIE_REFUSED_ROWS_SCHEMA = '[type+id]';

/** A refused row as `DexieRefusedRowStore` writes it. */
export interface RefusedRowRecord {
  readonly type: string;
  readonly id: string;
  readonly payload: string;
}

type RefusedRowTable = Table<RefusedRowRecord, [string, string]>;

/** Dexie implementation of the store of refused rows. */
export class DexieRefusedRowStore implements RefusedRowStore {
  public constructor(
    private readonly table: RefusedRowTable,
    private readonly assertAvailable: () => void = () => undefined,
    private readonly run: RunOperation = outsideZone,
  ) {}

  public async get(type: string, id: string): Promise<RefusedRow | undefined> {
    this.assertAvailable();
    const record = await this.run(() => this.table.get([type, id]));
    return record === undefined ? undefined : refusedRow(record);
  }

  public async put(row: RefusedRow): Promise<void> {
    this.assertAvailable();
    const record = { type: row.type, id: row.id, payload: JSON.stringify(row) };
    await write(this.run, () => this.table.put(record).then(() => undefined));
  }

  public async delete(type: string, id: string): Promise<void> {
    this.assertAvailable();
    await write(this.run, () => this.table.delete([type, id]));
  }

  public async list(): Promise<readonly RefusedRow[]> {
    this.assertAvailable();
    return (await this.run(() => this.table.toArray())).map(refusedRow);
  }

  public async clear(): Promise<void> {
    this.assertAvailable();
    await write(this.run, () => this.table.clear());
  }
}

/**
 * The transaction for `applyPulledRows` in a product's own Dexie database. The database needs
 * `enableAttempts` and a table with `DEXIE_REFUSED_ROWS_SCHEMA` that is part of the transaction.
 */
export function dexieRowTransaction(
  transaction: Transaction,
  refusedRowsTable: string,
): RowTransaction<Transaction> {
  return {
    refusedRows: new DexieRefusedRowStore(
      transaction.table<RefusedRowRecord, [string, string]>(refusedRowsTable),
      undefined,
      insideTransaction,
    ),
    attempt: <TResult>(work: (context: Transaction) => MaybePromise<TResult>) =>
      attemptIn(transaction, () => work(transaction)),
  };
}

/** Maps a unique index that refused a write to `conflict`. IndexedDB checks nothing else. */
export function dexieRowRefusal(error: unknown): RowRefusal | undefined {
  if (error instanceof Dexie.BulkError) {
    const { failures } = error;
    return failures.length > 0 && failures.every(isConstraintError) ? 'conflict' : undefined;
  }
  return isConstraintError(error) ? 'conflict' : undefined;
}

function isConstraintError(error: unknown): boolean {
  return error instanceof Error && error.name === 'ConstraintError';
}

function refusedRow({ payload }: RefusedRowRecord): RefusedRow {
  return JSON.parse(payload) as RefusedRow;
}
