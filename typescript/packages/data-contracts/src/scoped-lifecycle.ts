import { ignoreFailure } from '@baukit/async';

import { erasureFailure, missingEraseHook, profileErasedError } from './erasure-errors.js';
import type { PersistenceIdentityMismatchError } from './identity-error.js';
import { isPersistenceIdentityMismatchError, requiredIdentityPart } from './identity-error.js';
import {
  listScopedPersistenceRegistryEntries,
  recordScopedPersistenceErasure,
  removeScopedPersistenceRegistryEntry,
  resolveScopedStore,
} from './identity.js';
import { ownerOfAccount, recordOwnerErasure, recordPartitionUse } from './partition-owner.js';
import type {
  ClosableScopedPersistence,
  ErasedProfile,
  ErasedProfileOutcome,
  OpenScopedPersistenceContext,
  ProfileErasureCleanup,
  ScopedPersistenceLifecycleOptions,
  ScopedPersistenceLifecycleState,
  ScopedPersistencePartition,
  TokenAccount,
} from './scoped-lifecycle-contracts.js';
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

export type {
  ClosableScopedPersistence,
  ErasedProfile,
  OpenScopedPersistenceContext,
  ProfileErasureCleanup,
  ScopedPersistenceLifecycleOptions,
  ScopedPersistenceLifecycleState,
  ScopedPersistencePartition,
  TokenAccount,
} from './scoped-lifecycle-contracts.js';

/**
 * Serializes identity transitions, hides stale handles immediately, and only
 * publishes a partition after the product's open/migrate/hydrate hook resolves.
 */
export class ScopedPersistenceLifecycle<TPersistence extends ClosableScopedPersistence> {
  private activePartition: ScopedPersistencePartition<TPersistence> | undefined;
  private lastSelectedPartition: OpenScopedPersistenceContext | undefined;
  private readonly erasedProfiles = new Map<string, ErasedProfileOutcome>();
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

  /**
   * Opens `subject`'s partition. `account` is the account of the token that confirmed `subject`. The
   * registry keeps a digest of it, so `handleAccountErased` finds the partition after a restart.
   * Leave it out when one profile has several logins, or when a login can move to another profile.
   */
  public selectSubject(
    subject: string,
    account?: TokenAccount,
  ): Promise<ScopedPersistencePartition<TPersistence> | undefined> {
    requiredIdentityPart(subject, 'Authenticated subject');
    if (this.lifecycleState.status === 'ready' && this.activePartition?.subject === subject) {
      return Promise.resolve(this.activePartition);
    }
    const revision = ++this.revision;
    this.lifecycleState = { status: 'initializing', subject };
    return this.enqueue(() => this.selectSubjectLocked(subject, account, revision));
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
      if (partition !== undefined) this.erasedProfiles.set(subject, { cleanup, error });
      try {
        if (partition !== undefined) await this.eraseLastPartition(partition);
        if (erase === undefined) {
          throw missingEraseHook();
        }
        cleanup = 'complete';
      } catch (cause) {
        cleanup = 'failed';
        error = erasureFailure(cause);
        throw cause;
      } finally {
        if (partition !== undefined) this.erasedProfiles.set(subject, { cleanup, error });
        if (revision === this.revision) this.blockErasedProfile({ cleanup, error });
      }
    });
  }

  /**
   * Erases the partitions that `erased.account` owns, also when this process never opened them. With a
   * `profileId` only that one. It never touches the selected partition, one without a recorded owner,
   * or one that a newer token confirmed. When it fails, it rejects, the state reports `cleanup: 'failed'`
   * unless another profile is selected, and the next transition tries again.
   */
  public handleAccountErased(erased: ErasedProfile): Promise<void> {
    const revision = this.revision;
    return this.enqueue(async () => {
      try {
        await this.eraseAccount(erased);
      } catch (cause) {
        const { status } = this.lifecycleState;
        const isAnotherSelected = status === 'ready' || status === 'initializing';
        if (revision === this.revision && !isAnotherSelected) {
          this.blockErasedProfile({ cleanup: 'failed', error: erasureFailure(cause) });
        }
        throw cause;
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

  private async recordUse(subject: string, account?: TokenAccount): Promise<void> {
    const { namespace, registry } = this.options;
    const owner = await ownerOfAccount(account, this.options);
    await ignoreFailure(
      recordPartitionUse({ namespace, registry, subject, usedAt: this.now(), owner }),
      'an old or missing time only delays the purge, and a missing owner only keeps a partition',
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
    account: TokenAccount | undefined,
    revision: number,
  ): Promise<ScopedPersistencePartition<TPersistence> | undefined> {
    try {
      await this.closeAndReset();
      if (revision !== this.revision) return undefined;
      const erased = this.erasedProfiles.get(subject);
      if (erased !== undefined) {
        this.blockErasedProfile(erased);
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
      await this.recordUse(subject, account);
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
    const erased = await this.finishErasure(context, erase);
    if (revision === this.revision) this.blockErasedProfile(erased);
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

  private async eraseAccount({ account, profileId }: ErasedProfile): Promise<void> {
    const owner = await ownerOfAccount(account, this.options);
    if (owner === undefined) return;
    const { namespace, registry } = this.options;
    if (this.options.erase === undefined) throw missingEraseHook();
    const isKept = (subject: string): boolean =>
      this.isSelected(subject) || (profileId !== undefined && subject !== profileId);
    this.unfinishedErasures ??= await this.readUnfinishedErasures();
    const refused = { owner, isProfileKnown: profileId !== undefined };
    for (const context of await recordOwnerErasure({ namespace, registry, refused, isKept })) {
      this.unfinishedErasures.set(context.subject, context);
    }
    const failure = await this.finishErasures();
    if (failure !== undefined) throw failure;
  }

  /** Marks first, so the next start finishes what stops here. A broken registry stops no deletion. */
  private async eraseLastPartition(partition: OpenScopedPersistenceContext): Promise<void> {
    const { namespace, registry, erase } = this.options;
    const { subject } = partition;
    const marking = recordScopedPersistenceErasure({ namespace, subject, registry });
    await ignoreFailure(marking, 'reported below, after the deletion');
    await this.closeAndReset();
    if (erase !== undefined) await this.erasePartition(partition, erase);
    await marking;
  }

  /** Tries every unfinished erasure and returns the last failure. The next transition tries again. */
  private async finishErasures(): Promise<Error | undefined> {
    const erase = this.options.erase;
    if (erase === undefined) return undefined;
    let failure: Error | undefined;
    this.unfinishedErasures ??= await this.readUnfinishedErasures();
    for (const context of [...this.unfinishedErasures.values()]) {
      try {
        await this.finishErasure(context, erase);
      } catch (cause) {
        failure = erasureFailure(cause);
      }
    }
    return failure;
  }

  private async finishErasure(
    context: OpenScopedPersistenceContext,
    erase: ScopedPartitionStorage['erase'],
  ): Promise<ErasedProfileOutcome> {
    await this.erasePartition(context, erase);
    const erased = { cleanup: 'complete', error: profileErasedError() } as const;
    this.erasedProfiles.set(context.subject, erased);
    return erased;
  }

  /** Every step can stop and run again. The registry entry goes last, because it names the rest. */
  private async erasePartition(
    { subject, storeName }: OpenScopedPersistenceContext,
    erase: ScopedPartitionStorage['erase'],
  ): Promise<void> {
    const { namespace, registry, erasureMarker } = this.options;
    if (await this.isMarkedErased(subject)) {
      this.unfinishedErasures?.set(subject, { subject, storeName });
      await ignoreFailure(
        recordScopedPersistenceErasure({ namespace, subject, registry }),
        'the erasure marker already names this partition',
      );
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
