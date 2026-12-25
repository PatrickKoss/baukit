import { StorageError, normalizeStorageError } from '@baukit/data-contracts';
import { Dexie } from 'dexie';

/** Runs one table operation of a store. */
export type RunOperation = <TResult>(operation: () => PromiseLike<TResult>) => PromiseLike<TResult>;

/**
 * Starts the operation outside Dexie's promise zone. Code that awaited a call of a transaction can
 * still be in that transaction's zone, where an unbound table would join it. A table bound to a
 * transaction stays in it.
 */
export function outsideZone<TResult>(operation: () => PromiseLike<TResult>): PromiseLike<TResult> {
  return Dexie.ignoreTransaction(operation);
}

export async function insideTransaction<TResult>(
  operation: () => PromiseLike<TResult>,
): Promise<TResult> {
  try {
    return await outsideZone(operation);
  } catch (cause) {
    if (cause instanceof Dexie.TransactionInactiveError) {
      throw new StorageError(
        'storage_closed',
        'IndexedDB refused the call because the transaction was not active. Call the context only from its own callback, and await nothing but calls of the context there.',
        { cause },
      );
    }
    throw cause;
  }
}

export async function write<TResult>(
  run: RunOperation,
  operation: () => PromiseLike<TResult>,
): Promise<TResult> {
  try {
    return await run(operation);
  } catch (cause) {
    throw normalizeStorageError(cause);
  }
}
