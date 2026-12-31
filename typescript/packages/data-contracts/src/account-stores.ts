import type { MaybePromise } from './contracts.js';
import type { OpenScopedPersistenceContext } from './scoped-lifecycle-contracts.js';

/** One account-scoped store whose sign-out and erasure behavior is declared explicitly. */
export interface AccountStore {
  readonly name: string;
  /** `'kept'` says on purpose that the data stays after a sign-out. */
  readonly signedOut: (() => MaybePromise<void>) | 'kept';
  /** `'nothing-stored'` says that the store has no data on the device. */
  readonly erased:
    ((context: OpenScopedPersistenceContext) => MaybePromise<void>) | 'nothing-stored';
}

export interface AccountStoreHooks {
  readonly resetUserScopedState: () => Promise<void>;
  readonly erase: (context: OpenScopedPersistenceContext) => Promise<void>;
}

async function runStores(
  action: 'reset' | 'erase',
  stores: readonly AccountStore[],
  step: (store: AccountStore) => MaybePromise<void> | undefined,
): Promise<void> {
  const failures: { readonly name: string; readonly cause: unknown }[] = [];
  for (const store of stores) {
    try {
      await step(store);
    } catch (cause) {
      failures.push({ name: store.name, cause });
    }
  }
  if (failures.length === 0) return;
  if (failures.length === 1) {
    const [only] = failures;
    if (only !== undefined && only.cause instanceof Error) throw only.cause;
    throw new Error(`Account store ${action} failed for ${only?.name ?? 'unknown'}.`, {
      cause: only?.cause,
    });
  }
  const names = failures.map(({ name }) => name).join(', ');
  throw new AggregateError(
    failures.map(({ cause }) => cause),
    `Account store ${action} failed for: ${names}.`,
  );
}

/**
 * Combines a fixed list of account-scoped stores into the `resetUserScopedState` and `erase`
 * hooks of `ScopedPersistenceLifecycle`. Runs every store in list order even if an earlier one
 * fails.
 */
export function accountStores(stores: readonly AccountStore[]): AccountStoreHooks {
  const list = [...stores];
  return {
    resetUserScopedState: () =>
      runStores('reset', list, (store) =>
        store.signedOut === 'kept' ? undefined : store.signedOut(),
      ),
    erase: (context) =>
      runStores('erase', list, (store) =>
        store.erased === 'nothing-stored' ? undefined : store.erased(context),
      ),
  };
}
