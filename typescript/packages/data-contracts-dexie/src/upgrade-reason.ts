import { Dexie, type Version } from 'dexie';

/** The callback of `Version.upgrade`. */
export type DexieUpgrade = Parameters<Version['upgrade']>[0];

interface UpgradeRequest {
  readonly error: Error | null;
  addEventListener(
    type: 'success' | 'error',
    listener: (event: { preventDefault(): void; stopPropagation(): void }) => void,
  ): void;
}

interface UpgradeTransaction {
  readonly error: Error | null;
  readonly objectStoreNames: Iterable<string>;
  objectStore(name: string): { count(): UpgradeRequest };
}

/** Answers after the requests before it, so also after the browser has filled the new indexes. */
function indexFailure(transaction: UpgradeTransaction): PromiseLike<Error | null> {
  const [storeName] = transaction.objectStoreNames;
  if (storeName === undefined) return Dexie.Promise.resolve(null);
  return new Dexie.Promise<Error | null>((resolve) => {
    const request = transaction.objectStore(storeName).count();
    request.addEventListener('success', () => {
      resolve(null);
    });
    request.addEventListener('error', (event) => {
      event.preventDefault();
      event.stopPropagation();
      resolve(transaction.error ?? request.error);
    });
  });
}

/**
 * Makes `open()` reject with the `ConstraintError` when stored rows break a new unique index. Without it the
 * first request of the upgrade callback fails with `InvalidStateError` or `AbortError`, and Dexie reports that
 * one. Callbacks without a request don't need it.
 */
export function reportIndexFailure(upgrade: DexieUpgrade): DexieUpgrade {
  return async (transaction) => {
    const failure = await indexFailure(transaction.idbtrans);
    if (failure !== null) throw failure;
    await upgrade(transaction);
  };
}
