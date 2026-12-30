import { normalizeStorageError, StorageError } from './contracts.js';
import type { LifecycleState } from './lifecycle-state.js';
import type {
  ClosableScopedPersistence,
  OpenScopedPersistenceContext,
  ScopedPersistencePartition,
} from './scoped-lifecycle-contracts.js';

/**
 * How `replaceDamaged` ended.
 *
 * - `replaced`: the damaged store is deleted. `partition` is the new one, or `undefined` when a transition
 *   that began meanwhile decides what opens.
 * - `not-damaged`: nothing was deleted, because no damaged store of this account blocks the lifecycle.
 * - `delete-failed`: the store may still be there, and the lifecycle stays blocked. It can be asked again.
 * - `open-failed`: the damaged store is deleted, but the new one did not open.
 */
export type ReplaceDamagedResult<TPersistence extends ClosableScopedPersistence> =
  | {
      readonly status: 'replaced';
      readonly partition: ScopedPersistencePartition<TPersistence> | undefined;
    }
  | { readonly status: 'not-damaged' }
  | { readonly status: 'delete-failed' | 'open-failed'; readonly error: Error };

interface FailedStore {
  readonly context: OpenScopedPersistenceContext;
  readonly cause: unknown;
  readonly revision: number;
}

interface DamagedStoreOptions<TPersistence extends ClosableScopedPersistence> {
  readonly states: LifecycleState<TPersistence>;
  readonly revision: () => number;
  readonly startTransition: () => number;
  /** The product's `open` hook. */
  readonly openStore: (context: OpenScopedPersistenceContext) => Promise<TPersistence>;
  readonly deleteStore: ((context: OpenScopedPersistenceContext) => Promise<void>) | undefined;
  readonly open: (
    subject: string,
    revision: number,
  ) => Promise<ScopedPersistencePartition<TPersistence> | undefined>;
}

function isStorageError(cause: unknown): boolean {
  if (normalizeStorageError(cause) instanceof StorageError) return true;
  const visited = new Set<unknown>();
  let error = cause;
  while (error instanceof Error && !visited.has(error)) {
    if (error instanceof StorageError) return true;
    visited.add(error);
    error = error.cause;
  }
  return false;
}

function failure(cause: unknown, message: string): Error {
  return cause instanceof Error ? cause : new Error(message);
}

/** Remembers the store whose opening failed, and replaces it on request. Callers serialize it. */
export class DamagedStore<TPersistence extends ClosableScopedPersistence> {
  private failed: FailedStore | undefined;

  public constructor(private readonly options: DamagedStoreOptions<TPersistence>) {}

  public async openStore(
    context: OpenScopedPersistenceContext,
    revision: number,
  ): Promise<TPersistence> {
    try {
      return await this.options.openStore(context);
    } catch (cause) {
      this.failed = { context, cause, revision };
      throw cause;
    }
  }

  public async replace(subject: string): Promise<ReplaceDamagedResult<TPersistence>> {
    const { deleteStore, open, revision: currentRevision, startTransition, states } = this.options;
    if (deleteStore === undefined) {
      throw new Error('Replacing a damaged store requires the deleteDamagedStore hook.');
    }
    const blocked = states.current;
    const damaged = this.damagedStoreOf(subject);
    if (damaged === undefined) return { status: 'not-damaged' };
    const revision = startTransition();
    states.current = { status: 'initializing', subject };
    try {
      await deleteStore(damaged.context);
    } catch (cause) {
      if (revision === currentRevision()) {
        this.failed = { ...damaged, revision };
        states.current = blocked;
      }
      return { status: 'delete-failed', error: failure(cause, 'Deleting the store failed.') };
    }
    try {
      return { status: 'replaced', partition: await open(subject, revision) };
    } catch (cause) {
      return { status: 'open-failed', error: failure(cause, 'Opening the new store failed.') };
    }
  }

  private damagedStoreOf(subject: string): FailedStore | undefined {
    const { revision, states } = this.options;
    const { failed } = this;
    const { current } = states;
    if (failed?.context.subject !== subject || failed.revision !== revision()) return undefined;
    if (current.status !== 'blocked' || current.reason !== 'initialization-failed')
      return undefined;
    return isStorageError(failed.cause) ? undefined : failed;
  }
}
