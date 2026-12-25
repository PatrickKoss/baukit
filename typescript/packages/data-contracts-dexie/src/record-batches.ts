import { Dexie, type Table, type Transaction } from 'dexie';

import { insideTransaction, outsideZone } from './operations.js';

/** Runs the write of many rows so that a failure leaves none of them behind. */
export type RunBatch = (
  table: Table<unknown, string>,
  write: () => PromiseLike<unknown>,
) => Promise<void>;

export async function inOwnTransaction(
  table: Table<unknown, string>,
  write: () => PromiseLike<unknown>,
): Promise<void> {
  await outsideZone(() => table.db.transaction('rw', table, () => firstFailure(write())));
}

/** IndexedDB keeps the rows that it wrote before a failure, so a failure aborts the transaction. */
export function abortingOnFailure(transaction: Transaction): RunBatch {
  return async (_table, write) => {
    try {
      await insideTransaction(() => firstFailure(write()));
    } catch (cause) {
      transaction.abort();
      throw cause;
    }
  };
}

/** Rejects with the error of the first row and not with Dexie's summary, which hides its name. */
function firstFailure(written: PromiseLike<unknown>): PromiseLike<unknown> {
  return written.then(undefined, (cause: unknown) => {
    throw cause instanceof Dexie.BulkError ? (cause.failures[0] ?? cause) : cause;
  });
}
