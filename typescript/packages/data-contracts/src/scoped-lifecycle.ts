import { ignoreFailure } from '@baukit/async';

import type { MaybePromise } from './contracts.js';
import type { ProfileErasureMarkerStore } from './erasure.js';
import type { PersistenceIdentityMismatchError } from './identity-error.js';
import { isPersistenceIdentityMismatchError, requiredIdentityPart } from './identity-error.js';
import {
  listScopedPersistenceRegistryEntries,
  recordScopedPersistenceErasure,
  recordScopedPersistenceUse,
  removeScopedPersistenceRegistryEntry,
  resolveScopedStore,
  type ResolveScopedStoreOptions,
  type ScopedPersistenceResolver,
} from './identity.js';
import {
  deleteSignedOut,
  listSignedOut,
  purgeSignedOut,
  type DeleteSignedOutPartitionOptions,
  type DeleteSignedOutPartitionResult,
  type PurgeSignedOutPartitionsOptions,
  type PurgeSignedOutPartitionsResult,
  type ScopedPartitionStorage,
  type SignedOutPartition,
  type SignedOutPartitionAccess,
} from './signed-out-partitions.js';

export interface ClosableScopedPersistence {
  close(): Promise<void>;
}

export interface OpenScopedPersistenceContext {
  readonly subject: string;
  readonly storeName: string;
}

export interface ScopedPersistencePartition<
  TPersistence extends ClosableScopedPersistence,
> extends OpenScopedPersistenceContext {
  readonly persistence: TPersistence;
}

export type ProfileErasureCleanup = 'pending' | 'complete' | 'failed';

interface ErasedProfileOutcome {
  cleanup: ProfileErasureCleanup;
  error: Error;
}

export type ScopedPersistenceLifecycleState<TPersistence extends ClosableScopedPersistence> =
  | { readonly status: 'signed-out' }
  | { readonly status: 'initializing'; readonly subject: string }
  | {
      readonly status: 'ready';
      readonly partition: ScopedPersistencePartition<TPersistence>;
    }
  | {
      readonly status: 'blocked';
      readonly reason: 'identity-mismatch' | 'initialization-failed' | 'session-expired';
      readonly error: Error;
    }
  | {
      readonly status: 'blocked';
      readonly reason: 'profile-erased';
      readonly cleanup: ProfileErasureCleanup;
      readonly error: Error;
    };

export interface ScopedPersistenceLifecycleOptions<
  TPersistence extends ClosableScopedPersistence,
> extends Omit<ResolveScopedStoreOptions, 'subject'> {
  /** Overrides registry resolution while retaining lifecycle transition guarantees. */
  readonly resolveStore?: ScopedPersistenceResolver;
  readonly open: (context: OpenScopedPersistenceContext) => Promise<TPersistence>;
  /** Deletes a closed partition. Every method that erases local data requires it. */
  readonly erase?: ScopedPartitionStorage['erase'];
  /** Without it every signed-out partition counts as unreadable, so a purge keeps them all. */
  readonly countUnsentChanges?: ScopedPartitionStorage['countUnsentChanges'];
  readonly resetUserScopedState: () => MaybePromise<void>;
  /**
   * After a crash mid-erasure, the first transition erases every marked account's partition, whoever
   * signs in, also with unsent changes. A marked account's partition never reopens.
   */
  readonly erasureMarker?: ProfileErasureMarkerStore;
  /** Milliseconds since the epoch. Defaults to `Date.now`. */
  readonly now?: () => number;
}

/**
 * Serializes identity transitions, hides stale handles immediately, and only
 * publishes a partition after the product's open/migrate/hydrate hook resolves.
 */
export class ScopedPersistenceLifecycle<TPersistence extends ClosableScopedPersistence> {
  private activePartition: ScopedPersistencePartition<TPersistence> | undefined;
  private lastSelectedPartition: OpenScopedPersistenceContext | undefined;
  private erasedProfile: ({ readonly subject: string } & ErasedProfileOutcome) | undefined;
  /** Erasures an earlier process or a failed attempt left behind. Undefined until read. */
  private unfinishedErasures: Map<string, OpenScopedPersistenceContext> | undefined;
  private transitionTail: Promise<void> = Promise.resolve();
  private revision = 0;
  private currentState: ScopedPersistenceLifecycleState<TPersistence> = { status: 'signed-out' };
  private readonly listeners = new Set<() => void>();

  public constructor(private readonly options: ScopedPersistenceLifecycleOptions<TPersistence>) {}

  public get state(): ScopedPersistenceLifecycleState<TPersistence> {
    return this.currentState;
  }

  /** Calls `listener` after every state change. Returns a function that stops it. */
  public subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  /** Returns no persistence while a transition is pending or blocked. */
  public current(): ScopedPersistencePartition<TPersistence> | undefined {
    return this.lifecycleState.status === 'ready' ? this.activePartition : undefined;
  }

  public selectSubject(
    subject: string,
  ): Promise<ScopedPersistencePartition<TPersistence> | undefined> {
    requiredIdentityPart(subject, 'Authenticated subject');
    if (this.lifecycleState.status === 'ready' && this.activePartition?.subject === subject) {
      return Promise.resolve(this.activePartition);
    }
    const revision = ++this.revision;
    this.lifecycleState = { status: 'initializing', subject };
    return this.enqueue(() => this.selectSubjectLocked(subject, revision));
  }

  public clear(): Promise<void> {
    const revision = ++this.revision;
    this.lifecycleState = { status: 'signed-out' };
    return this.enqueue(async () => {
      await this.closeAndReset();
      if (revision === this.revision) this.lifecycleState = { status: 'signed-out' };
    });
  }

  /** Closes and deletes the active partition, then removes its registry mapping. */
  public eraseActivePartition(): Promise<boolean> {
    const partition = this.current();
    if (partition === undefined) return Promise.resolve(false);
    const erase = this.options.erase;
    if (erase === undefined) {
      return Promise.reject(missingEraseHook());
    }

    const revision = ++this.revision;
    this.activePartition = undefined;
    this.lifecycleState = { status: 'signed-out' };
    return this.enqueue(async () => {
      await this.closePartitionAndReset(partition);
      await this.erasePartition(partition, erase);
      if (revision === this.revision) this.lifecycleState = { status: 'signed-out' };
      return true;
    });
  }

  /**
   * Erases `subject`'s last selected partition, even after session cleanup closed it.
   * A no-op while another subject is selected, so a stale signal cannot erase it.
   */
  public handleProfileErased(subject: string): Promise<void> {
    requiredIdentityPart(subject, 'Erased subject');
    if (this.anotherSubjectSelected(subject)) return Promise.resolve();
    const erase = this.options.erase;
    const revision = ++this.revision;
    let cleanup: ProfileErasureCleanup = 'pending';
    let error = profileErasedError();
    this.blockErasedProfile({ cleanup, error });
    return this.enqueue(async () => {
      const partition =
        this.lastSelectedPartition?.subject === subject ? this.lastSelectedPartition : undefined;
      if (partition !== undefined) this.erasedProfile = { subject, cleanup, error };
      try {
        if (partition !== undefined) await this.closeAndReset();
        if (erase === undefined) {
          throw missingEraseHook();
        }
        if (partition !== undefined) await this.erasePartition(partition, erase);
        cleanup = 'complete';
      } catch (cause) {
        cleanup = 'failed';
        error = cause instanceof Error ? cause : new Error('Local profile erasure failed.');
        throw cause;
      } finally {
        if (this.erasedProfile !== undefined && this.erasedProfile.subject === partition?.subject) {
          this.erasedProfile.cleanup = cleanup;
          this.erasedProfile.error = error;
        }
        if (revision === this.revision) this.blockErasedProfile({ cleanup, error });
      }
    });
  }

  /**
   * Lists the registered partitions of accounts that are not selected. Partitions named by
   * `resolveStore` are not registered, so they never appear here.
   */
  public listSignedOutPartitions(): Promise<readonly SignedOutPartition[]> {
    return this.enqueue(() => listSignedOut(this.signedOutAccess()));
  }

  /** Deletes one signed-out account's partition, but refuses while it may hold unsent changes. */
  public deleteSignedOutPartition(
    subject: string,
    options: DeleteSignedOutPartitionOptions = {},
  ): Promise<DeleteSignedOutPartitionResult> {
    requiredIdentityPart(subject, 'Signed-out subject');
    return this.enqueue(() => deleteSignedOut(this.signedOutAccess(), subject, options));
  }

  /**
   * Deletes signed-out partitions that nobody used for the given time and that hold no unsent
   * changes. Reports every partition it kept. A partition of unknown age starts its time now.
   */
  public purgeSignedOutPartitions(
    options: PurgeSignedOutPartitionsOptions,
  ): Promise<PurgeSignedOutPartitionsResult> {
    return this.enqueue(() => purgeSignedOut(this.signedOutAccess(), options));
  }

  /** Terminal auth expiry for `subject` closes its partition and remains blocked. */
  public handleSessionExpired(subject: string): Promise<void> {
    const error = new Error('The authenticated session expired; sign in again to continue.');
    return this.closeAndBlock(subject, { status: 'blocked', reason: 'session-expired', error });
  }

  /** Blocks `subject`'s open partition after a server subject recheck fails. */
  public blockIdentityMismatch(
    subject: string,
    error: PersistenceIdentityMismatchError,
  ): Promise<void> {
    return this.closeAndBlock(subject, { status: 'blocked', reason: 'identity-mismatch', error });
  }

  /** Increments on every transition; a value captured before async work fences it. */
  public get transitionRevision(): number {
    return this.revision;
  }

  private get lifecycleState(): ScopedPersistenceLifecycleState<TPersistence> {
    return this.currentState;
  }

  private set lifecycleState(next: ScopedPersistenceLifecycleState<TPersistence>) {
    this.currentState = next;
    for (const listener of this.listeners) listener();
  }

  private signedOutAccess(): SignedOutPartitionAccess {
    const { namespace, registry, countUnsentChanges, erase } = this.options;
    return {
      entries: () => listScopedPersistenceRegistryEntries({ namespace, registry }),
      isSelected: (subject) => this.isSelected(subject),
      countUnsentChanges,
      erase: (context) => {
        if (erase === undefined) return Promise.reject(missingEraseHook());
        return this.erasePartition(context, erase);
      },
      recordUse: (subject) => this.recordUse(subject),
      now: () => this.now(),
    };
  }

  private isSelected(subject: string): boolean {
    const state = this.lifecycleState;
    return (
      this.activePartition?.subject === subject ||
      (state.status === 'initializing' && state.subject === subject)
    );
  }

  private now(): number {
    return this.options.now?.() ?? Date.now();
  }

  private recordUse(subject: string): Promise<void> {
    const { namespace, registry } = this.options;
    return ignoreFailure(
      recordScopedPersistenceUse({ namespace, registry, subject, usedAt: this.now() }),
      'an old or missing time only delays the purge',
    );
  }

  private anotherSubjectSelected(subject: string): boolean {
    const state = this.lifecycleState;
    if (state.status === 'ready') return state.partition.subject !== subject;
    if (state.status === 'initializing') return state.subject !== subject;
    return false;
  }

  private closeAndBlock(
    subject: string,
    blocked: ScopedPersistenceLifecycleState<TPersistence>,
  ): Promise<void> {
    requiredIdentityPart(subject, 'Signalled subject');
    if (this.anotherSubjectSelected(subject)) return Promise.resolve();
    const revision = ++this.revision;
    this.lifecycleState = blocked;
    return this.enqueue(async () => {
      await this.closeAndReset();
      if (revision === this.revision) this.lifecycleState = blocked;
    });
  }

  private enqueue<TResult>(operation: () => Promise<TResult>): Promise<TResult> {
    const result = this.transitionTail.then(operation);
    this.transitionTail = result.then(
      () => undefined,
      () => undefined,
    );
    return result;
  }

  private async selectSubjectLocked(
    subject: string,
    revision: number,
  ): Promise<ScopedPersistencePartition<TPersistence> | undefined> {
    try {
      await this.closeAndReset();
      if (revision !== this.revision) return undefined;
      if (this.erasedProfile?.subject === subject) {
        this.blockErasedProfile(this.erasedProfile);
        return undefined;
      }
      if (this.lastSelectedPartition?.subject !== subject) this.lastSelectedPartition = undefined;
      const resolved =
        this.options.resolveStore === undefined
          ? await resolveScopedStore({ ...this.options, subject })
          : await this.options.resolveStore(subject);
      requiredIdentityPart(resolved.storeName, 'Resolved persistence store name');
      if (revision !== this.revision) return undefined;
      const context = {
        subject,
        storeName: resolved.storeName,
      };
      this.lastSelectedPartition = context;
      if (await this.finishMarkedErasure(context, revision)) return undefined;
      await this.recordUse(subject);
      if (revision !== this.revision) return undefined;
      const persistence = await this.options.open(context);
      if (revision !== this.revision) {
        await persistence.close();
        await this.options.resetUserScopedState();
        return undefined;
      }
      const partition = { subject, storeName: resolved.storeName, persistence };
      this.publish(partition);
      return partition;
    } catch (cause) {
      if (revision === this.revision) {
        const error =
          cause instanceof Error ? cause : new Error('Local data initialization failed.');
        this.lifecycleState = {
          status: 'blocked',
          reason: isPersistenceIdentityMismatchError(cause)
            ? 'identity-mismatch'
            : 'initialization-failed',
          error,
        };
      }
      throw cause;
    }
  }

  private publish(partition: ScopedPersistencePartition<TPersistence>): void {
    this.activePartition = partition;
    this.unfinishedErasures ??= new Map();
    this.lifecycleState = { status: 'ready', partition };
  }

  private blockErasedProfile({ cleanup, error }: ErasedProfileOutcome): void {
    this.lifecycleState = { status: 'blocked', reason: 'profile-erased', cleanup, error };
  }

  private async finishMarkedErasure(
    context: OpenScopedPersistenceContext,
    revision: number,
  ): Promise<boolean> {
    const unfinished = this.unfinishedErasures?.has(context.subject) === true;
    if (!unfinished && !(await this.isMarkedErased(context.subject))) return false;
    const erase = this.options.erase;
    if (erase === undefined) {
      throw missingEraseHook();
    }
    await this.erasePartition(context, erase);
    const error = profileErasedError();
    this.erasedProfile = { subject: context.subject, cleanup: 'complete', error };
    if (revision === this.revision) this.blockErasedProfile(this.erasedProfile);
    return true;
  }

  private async isMarkedErased(subject: string): Promise<boolean> {
    return (await this.options.erasureMarker?.isMarked(subject)) === true;
  }

  private async readUnfinishedErasures(): Promise<Map<string, OpenScopedPersistenceContext>> {
    const unfinished = new Map<string, OpenScopedPersistenceContext>();
    for (const { subject, storeName, erasing } of await this.signedOutAccess().entries()) {
      if (erasing === true || (await this.isMarkedErased(subject))) {
        unfinished.set(subject, { subject, storeName });
      }
    }
    return unfinished;
  }

  private async finishErasures(): Promise<void> {
    const { erase, erasureMarker } = this.options;
    if (erase === undefined || erasureMarker === undefined) return;
    this.unfinishedErasures ??= await this.readUnfinishedErasures();
    for (const context of [...this.unfinishedErasures.values()]) {
      await ignoreFailure(
        this.finishErasure(context, erase),
        'the next transition tries again, and a failed deletion must not block another account',
      );
    }
  }

  private async finishErasure(
    context: OpenScopedPersistenceContext,
    erase: ScopedPartitionStorage['erase'],
  ): Promise<void> {
    await this.erasePartition(context, erase);
    if (this.erasedProfile === undefined || this.erasedProfile.subject === context.subject) {
      this.erasedProfile = {
        subject: context.subject,
        cleanup: 'complete',
        error: profileErasedError(),
      };
    }
  }

  /** Every step can stop and run again. The registry entry goes last, because it names the rest. */
  private async erasePartition(
    { subject, storeName }: OpenScopedPersistenceContext,
    erase: ScopedPartitionStorage['erase'],
  ): Promise<void> {
    const { namespace, registry, erasureMarker } = this.options;
    if (await this.isMarkedErased(subject)) {
      this.unfinishedErasures?.set(subject, { subject, storeName });
      await recordScopedPersistenceErasure({ namespace, subject, registry });
    }
    await erase({ subject, storeName });
    await erasureMarker?.clear(subject);
    await removeScopedPersistenceRegistryEntry({ namespace, subject, registry });
    this.unfinishedErasures?.delete(subject);
    if (this.lastSelectedPartition?.subject === subject) {
      this.lastSelectedPartition = undefined;
    }
  }

  private async closeAndReset(): Promise<void> {
    const partition = this.activePartition;
    this.activePartition = undefined;
    await this.closePartitionAndReset(partition);
    if (partition !== undefined) await this.recordUse(partition.subject);
    await ignoreFailure(
      this.finishErasures(),
      'an unreadable registry fails the next account that opens',
    );
  }

  private async closePartitionAndReset(
    partition: ScopedPersistencePartition<TPersistence> | undefined,
  ): Promise<void> {
    let closeFailure: unknown;
    try {
      await partition?.persistence.close();
    } catch (cause) {
      closeFailure = cause;
    } finally {
      await this.options.resetUserScopedState();
    }
    if (closeFailure !== undefined) {
      throw closeFailure instanceof Error
        ? closeFailure
        : new Error('Closing the active local-data partition failed.');
    }
  }
}

function missingEraseHook(): Error {
  return new Error('Active partition erasure requires a configured persistence erase hook.');
}

function profileErasedError(): Error {
  return new Error('The server profile was erased; sign in again to continue.');
}
