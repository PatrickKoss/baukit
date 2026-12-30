import type { SyncFailure } from './error.js';

/** Sync activity, as named by the offline-readiness contract. */
export type SyncStatus = 'idle' | 'syncing' | 'pending' | 'attention' | 'auth' | 'error';

/** Progress of the initial pull that a cold start must complete. */
export type InitialPullStatus = 'uninitialized' | 'pulling' | 'settled';

/** Readiness of the local store, derived from pull progress and delivery. */
export type LocalStoreReadiness =
  'uninitialized' | 'pulling' | 'hydrated-empty' | 'hydrated-populated';

/** Initial readiness as the offline-readiness contract names it. */
export type InitialSyncState =
  'unknown' | 'syncing' | 'offline-cached' | 'sync-error-cached' | 'settled';

/**
 * One rejection that needs product or user action. `entityType` and `entityId`
 * are opaque to baukit; products name their own entities.
 */
export type SyncAttentionItem<
  T = {
    entityType: string;
    entityId: string;
  },
> = T;

/** How many pulled rows the app refused and kept aside, as `countRefusedRows` returns them. */
export interface SyncRefusedRowCounts {
  readonly count: number;
  /** Rows that a newer version of the app can read. */
  readonly needsUpdate: number;
  /** Rows that wait for another row. An update of the app does not help them. */
  readonly waiting: number;
  readonly byType: readonly { readonly type: string; readonly count: number }[];
}

const NO_REFUSED_ROWS: SyncRefusedRowCounts = {
  count: 0,
  needsUpdate: 0,
  waiting: 0,
  byType: [],
};

/** What the engine reported last, for showing it. Nothing here reads the local database. */
export interface SyncStatusSnapshot<TAttention = SyncAttentionItem> {
  /** `idle` does not prove that every change was sent, see `pendingCount`. */
  status: SyncStatus;
  lastAttemptAt: string | null;
  lastSuccessAt: string | null;
  error: string | null;
  failure: SyncFailure | null;
  retrying: boolean;
  retryAt: string | null;
  /** The rejections of the engine's last call. `setIdle` empties the list. */
  attention: readonly TAttention[];
  /**
   * Unsent changes as of the engine's last call. It can be 0 although a change waits, for example one
   * made during a running sync, because `setIdle` sets it to 0. Before a sign-out or a deletion of local
   * data, count the outbox in the storage, with the function that you pass as `countUnsentChanges` to
   * `@baukit/data-contracts`.
   */
  pendingCount: number;
  /**
   * As of the last `setRefusedRows` or `hydrate`. Rows of the server that this app version cannot store. The sync did not fail because of them,
   * and they are no unsent changes.
   */
  refusedRows: SyncRefusedRowCounts;
  initialPullStatus: InitialPullStatus;
  /**
   * Increments when a run ends, also after a failed one, which may have applied some changes before
   * it failed. `hydrate` increments it too and `reset` sets it to 0, so compare it with `!==`.
   */
  refreshRevision: number;
  /** Set when identity or corruption makes the local store unusable. */
  securityBlock: string | null;
}

export interface LocalStoreReadinessInput {
  initialPullStatus: InitialPullStatus;
  refreshRevision: number;
  deliveredRevision: number | null;
  hasData: boolean;
}

export interface SyncStatusHydration<TAttention = SyncAttentionItem> {
  lastAttemptAt: string | null;
  lastSuccessAt: string | null;
  attention?: readonly TAttention[];
  /** Count the outbox for it. Without a number the store reports 0 and `idle`. */
  pendingCount?: number;
  refusedRows?: SyncRefusedRowCounts;
}

export interface SyncFailureUpdate {
  /** Defaults to the store's current pending count. */
  pendingCount?: number;
  /** Defaults to the current time. */
  attemptAt?: string;
  /** Marks a retry as scheduled. Rate-limit failures use their own `retryAt`. */
  retryAt?: string | null;
}

export interface SyncStatusStoreOptions {
  clock?: () => string;
}

function initialSnapshot<TAttention>(): SyncStatusSnapshot<TAttention> {
  return {
    status: 'idle',
    lastAttemptAt: null,
    lastSuccessAt: null,
    error: null,
    failure: null,
    retrying: false,
    retryAt: null,
    attention: [],
    pendingCount: 0,
    refusedRows: NO_REFUSED_ROWS,
    initialPullStatus: 'uninitialized',
    refreshRevision: 0,
    securityBlock: null,
  };
}

/**
 * Maps pull progress and snapshot delivery onto local-store readiness.
 *
 * A consumer that has not yet received the newest `refreshRevision` still reads
 * stale data, so it stays `pulling` rather than claiming a settled empty state.
 */
export function deriveLocalStoreReadiness({
  initialPullStatus,
  refreshRevision,
  deliveredRevision,
  hasData,
}: LocalStoreReadinessInput): LocalStoreReadiness {
  if (initialPullStatus === 'uninitialized') return 'uninitialized';
  if (initialPullStatus === 'pulling' || deliveredRevision !== refreshRevision) return 'pulling';
  return hasData ? 'hydrated-populated' : 'hydrated-empty';
}

/** Maps a snapshot onto the contract's initial-readiness vocabulary. */
export function deriveInitialSyncState({
  initialPullStatus,
  lastSuccessAt,
  status,
  failure,
}: Pick<
  SyncStatusSnapshot,
  'failure' | 'initialPullStatus' | 'lastSuccessAt' | 'status'
>): InitialSyncState {
  if (initialPullStatus === 'uninitialized') return 'unknown';
  if (initialPullStatus === 'pulling') return 'syncing';
  if (lastSuccessAt === null && failure !== null) {
    return failure.kind === 'network' ? 'offline-cached' : 'sync-error-cached';
  }
  if (status === 'error' && lastSuccessAt === null) return 'sync-error-cached';
  return 'settled';
}

function failedStatus(attentionCount: number, pendingCount: number): SyncStatus {
  const settled = settledStatus(attentionCount, pendingCount);
  return settled === 'idle' ? 'error' : settled;
}

function settledStatus(attentionCount: number, pendingCount: number): SyncStatus {
  if (attentionCount > 0) return 'attention';
  return pendingCount > 0 ? 'pending' : 'idle';
}

/**
 * Observable sync status, with no React and no state library.
 *
 * Products subscribe directly, or adapt {@link SyncStatusStore.subscribe} and
 * {@link SyncStatusStore.getSnapshot} to whatever their UI layer expects.
 */
export class SyncStatusStore<TAttention = SyncAttentionItem> {
  private snapshot: SyncStatusSnapshot<TAttention> = initialSnapshot();
  private readonly listeners = new Set<(snapshot: SyncStatusSnapshot<TAttention>) => void>();
  private readonly clock: () => string;

  constructor(options: SyncStatusStoreOptions = {}) {
    this.clock = options.clock ?? (() => new Date().toISOString());
  }

  getSnapshot(): SyncStatusSnapshot<TAttention> {
    return this.snapshot;
  }

  subscribe(listener: (snapshot: SyncStatusSnapshot<TAttention>) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  setSyncing(attemptAt = this.clock()): void {
    this.set((state) => ({
      status: 'syncing',
      lastAttemptAt: attemptAt,
      error: null,
      retryAt: null,
      initialPullStatus: state.initialPullStatus === 'settled' ? 'settled' : 'pulling',
    }));
  }

  setIdle(successAt: string): void {
    this.set((state) => ({
      status: 'idle',
      lastAttemptAt: successAt,
      lastSuccessAt: successAt,
      error: null,
      failure: null,
      retrying: false,
      retryAt: null,
      attention: [],
      pendingCount: 0,
      initialPullStatus: 'settled',
      refreshRevision: state.refreshRevision + 1,
    }));
  }

  setAttention(items: readonly TAttention[], pendingCount: number): void {
    this.set((state) => ({
      status: items.length > 0 ? 'attention' : 'pending',
      error: null,
      failure: null,
      retrying: false,
      retryAt: null,
      attention: [...items],
      pendingCount,
      initialPullStatus: 'settled',
      refreshRevision: state.refreshRevision + 1,
    }));
  }

  setAuth(message: string, update: SyncFailureUpdate = {}): void {
    this.setFailure({ kind: 'auth' }, message, update);
  }

  setFailure(failure: SyncFailure, message: string, update: SyncFailureUpdate = {}): void {
    this.set((state) => {
      const nextPendingCount = update.pendingCount ?? state.pendingCount;
      const retryAt = failure.kind === 'rate_limited' ? failure.retryAt : (update.retryAt ?? null);
      return {
        status:
          failure.kind === 'auth' ? 'auth' : failedStatus(state.attention.length, nextPendingCount),
        lastAttemptAt: update.attemptAt ?? this.clock(),
        error: message,
        failure,
        retrying: retryAt !== null,
        retryAt,
        pendingCount: nextPendingCount,
        initialPullStatus: 'settled',
        refreshRevision: state.refreshRevision + 1,
      };
    });
  }

  setRetrying(retryAt: string, pendingCount?: number): void {
    this.set((state) => {
      const nextPendingCount = pendingCount ?? state.pendingCount;
      return {
        status: failedStatus(state.attention.length, nextPendingCount),
        retrying: true,
        retryAt,
        pendingCount: nextPendingCount,
      };
    });
  }

  /** Call it after each pull. It changes neither `status` nor `pendingCount`. */
  setRefusedRows(refusedRows: SyncRefusedRowCounts): void {
    this.set(() => ({ refusedRows }));
  }

  /** Updates `pendingCount` after a local write without changing `status`, `failure` or times. */
  setPendingCount(count: number): void {
    if (!Number.isInteger(count) || count < 0) {
      throw new RangeError('pendingCount must be a non-negative integer');
    }
    if (count === this.snapshot.pendingCount) return;
    this.set(() => ({ pendingCount: count }));
  }

  /** Restores persisted status on a cold start, before the first run. */
  hydrate(hydration: SyncStatusHydration<TAttention>): void {
    const items = hydration.attention ?? [];
    const pendingCount = hydration.pendingCount ?? 0;
    this.set((state) => ({
      status: settledStatus(items.length, pendingCount),
      lastAttemptAt: hydration.lastAttemptAt,
      lastSuccessAt: hydration.lastSuccessAt,
      error: null,
      failure: null,
      retrying: false,
      retryAt: null,
      attention: [...items],
      pendingCount,
      refusedRows: hydration.refusedRows ?? NO_REFUSED_ROWS,
      initialPullStatus: hydration.lastSuccessAt === null ? 'uninitialized' : 'settled',
      refreshRevision: state.refreshRevision + 1,
    }));
  }

  reset(): void {
    this.set(() => initialSnapshot());
  }

  setSecurityBlock(
    message: string,
    failure: Extract<SyncFailure, { kind: 'partition_mismatch' | 'local_apply' }> = {
      kind: 'local_apply',
    },
  ): void {
    this.set(() => ({
      status: 'error',
      lastAttemptAt: this.clock(),
      error: message,
      failure,
      retrying: false,
      retryAt: null,
      initialPullStatus: 'settled',
      securityBlock: message,
    }));
  }

  resumeAfterAuth(): void {
    this.set((state) => ({
      status: settledStatus(state.attention.length, state.pendingCount),
      error: null,
      failure: null,
      retrying: false,
      retryAt: null,
      initialPullStatus: state.lastSuccessAt === null ? 'uninitialized' : 'settled',
    }));
  }

  private set(
    update: (state: SyncStatusSnapshot<TAttention>) => Partial<SyncStatusSnapshot<TAttention>>,
  ): void {
    this.snapshot = { ...this.snapshot, ...update(this.snapshot) };
    this.listeners.forEach((listener) => {
      listener(this.snapshot);
    });
  }
}

/** Write-only view a sync run uses to report progress. */
export interface SyncStatusSink<TAttention = SyncAttentionItem> {
  setSyncing(attemptAt?: string): void;
  setIdle(successAt: string): void;
  setAttention(items: readonly TAttention[], pendingCount: number): void;
  setAuth(message: string, update?: SyncFailureUpdate): void;
  setFailure(failure: SyncFailure, message: string, update?: SyncFailureUpdate): void;
  setRetrying(retryAt: string, pendingCount?: number): void;
  setRefusedRows(refusedRows: SyncRefusedRowCounts): void;
}
