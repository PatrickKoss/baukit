import { ignoreFailure } from '@baukit/async';

import { closeAndResetState } from './close-persistence.js';
import {
  erasureFailure,
  missingEraseHook,
  openingFailure,
  profileErasedError,
} from './erasure-errors.js';
import type { PersistenceIdentityMismatchError } from './identity-error.js';
import { requiredIdentityPart } from './identity-error.js';
import { resolveScopedStore } from './identity.js';
import { PartitionRegistry } from './partition-registry.js';
import type {
  AccountErasure,
  ClosableScopedPersistence,
  ErasedProfile,
  ErasedProfileOutcome,
  FailedErasure,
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
  AccountErasure,
  ClosableScopedPersistence,
  ErasedProfile,
  FailedErasure,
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
  private readonly failures = new Map<string, FailedErasure>();
  private transitionTail: Promise<void> = Promise.resolve();
  private revision = 0;
  private currentState: ScopedPersistenceLifecycleState<TPersistence> = { status: 'signed-out' };
  private readonly listeners = new Set<() => void>();
  private readonly registry: PartitionRegistry;

  public constructor(private readonly options: ScopedPersistenceLifecycleOptions<TPersistence>) {
    this.registry = new PartitionRegistry(options);
  }

  public get state(): ScopedPersistenceLifecycleState<TPersistence> {
    return this.currentState;
  }

  /**
   * Partitions of erased accounts whose last deletion attempt failed. Every transition tries again and
   * calls the `subscribe` listeners when an entry comes or goes.
   */
  public get failedErasures(): readonly FailedErasure[] {
    return [...this.failures.values()];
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
      await closeAndResetState(partition.persistence, this.options.resetUserScopedState);
      const entryError = await this.erasePartition(partition, erase);
      if (entryError !== undefined) throw entryError;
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
   * `profileId`, the ID passed to `selectSubject`, only that one. Never the selected one: it goes when it
   * closes if `profileId` names it, else it stays. `AccountErasure` lists the cases. When it fails, it
   * rejects, the state reports `cleanup: 'failed'` unless another profile is selected, and the next
   * transition tries again. A failure of an earlier account is only in `failedErasures`.
   */
  public handleAccountErased(erased: ErasedProfile): Promise<AccountErasure> {
    const revision = this.revision;
    return this.enqueue(async () => {
      try {
        return await this.eraseAccount(erased);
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

  /**
   * Deletes one signed-out account's partition, but refuses while it may hold unsent changes. Rejects
   * only when the data could not be deleted. See `entryError` for a registry entry that stayed.
   */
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
    this.notify();
  }

  private notify(): void {
    for (const listener of this.listeners) listener();
  }

  private signedOutAccess(): SignedOutPartitionAccess {
    const { countUnsentChanges, erase } = this.options;
    return {
      entries: () => this.registry.entries(),
      isSelected: this.isSelected,
      countUnsentChanges,
      erase: (context) => {
        if (erase === undefined) return Promise.reject(missingEraseHook());
        return this.erasePartition(context, erase);
      },
      recordUse: (subject) => this.recordUse(subject),
      now: () => this.now(),
    };
  }

  private readonly isSelected = (subject: string): boolean => {
    const state = this.lifecycleState;
    return (
      this.activePartition?.subject === subject ||
      (state.status === 'initializing' && state.subject === subject)
    );
  };

  private now(): number {
    return this.options.now?.() ?? Date.now();
  }

  private recordUse(subject: string, account?: TokenAccount): Promise<void> {
    return this.registry.recordUse(subject, this.now(), account);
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
      if (revision === this.revision) this.lifecycleState = openingFailure(cause);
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
    if (!unfinished && !(await this.registry.isMarkedErased(context.subject))) return false;
    const erase = this.options.erase;
    if (erase === undefined) {
      throw missingEraseHook();
    }
    const erased = await this.finishErasure(context, erase);
    if (revision === this.revision) this.blockErasedProfile(erased);
    return true;
  }

  private async eraseAccount(refused: ErasedProfile): Promise<AccountErasure> {
    if (refused.account === undefined) return 'not-found';
    if (this.options.erase === undefined) throw missingEraseHook();
    this.unfinishedErasures ??= await this.registry.unfinishedErasures();
    const { outcome, erased } = await this.registry.markAccountErased(refused, this.isSelected);
    for (const context of erased) this.unfinishedErasures.set(context.subject, context);
    await this.finishErasures();
    for (const { subject } of erased) {
      const failure = this.failures.get(subject);
      if (failure !== undefined) throw failure.error;
    }
    return outcome;
  }

  /** The mark starts first, so the next start finishes what stops here. No deletion depends on it. */
  private async eraseLastPartition(partition: OpenScopedPersistenceContext): Promise<void> {
    const { erase, resetUserScopedState } = this.options;
    const marking = this.registry.markErased(partition.subject);
    const marked = ignoreFailure(marking, 'reported below, after the deletion');
    const active = this.activePartition;
    this.activePartition = undefined;
    await closeAndResetState(active?.persistence, resetUserScopedState);
    await marked;
    const marker = this.registry.isMarkedErased(partition.subject);
    if ((await ignoreFailure(marker, 'an unreadable marker counts as set')) !== false) {
      this.unfinishedErasures?.set(partition.subject, partition);
    }
    const entryError =
      erase === undefined ? undefined : await this.deletePartition(partition, erase);
    await marking;
    if (entryError !== undefined) throw entryError;
  }

  /** Tries every unfinished erasure. The next transition tries the failed ones again. */
  private async finishErasures(): Promise<void> {
    const erase = this.options.erase;
    if (erase === undefined) return;
    this.unfinishedErasures ??= await this.registry.unfinishedErasures();
    for (const context of await this.registry.markClosed(this.isSelected)) {
      this.unfinishedErasures.set(context.subject, context);
    }
    for (const context of [...this.unfinishedErasures.values()]) {
      await ignoreFailure(this.finishErasure(context, erase), 'kept in failedErasures');
    }
  }

  private async finishErasure(
    context: OpenScopedPersistenceContext,
    erase: ScopedPartitionStorage['erase'],
  ): Promise<ErasedProfileOutcome> {
    const { subject } = context;
    let dataDeleted = false;
    try {
      const entryError = await this.erasePartition(context, erase);
      dataDeleted = entryError !== undefined;
      if (entryError !== undefined) throw entryError;
    } catch (cause) {
      this.failures.set(subject, { subject, error: erasureFailure(cause), dataDeleted });
      this.notify();
      throw cause;
    }
    const erased = { cleanup: 'complete', error: profileErasedError() } as const;
    this.erasedProfiles.set(subject, erased);
    return erased;
  }

  private async erasePartition(
    context: OpenScopedPersistenceContext,
    erase: ScopedPartitionStorage['erase'],
  ): Promise<Error | undefined> {
    const { subject } = context;
    if ((await this.registry.copyMarker(subject)) === true) {
      this.unfinishedErasures?.set(subject, context);
    }
    return this.deletePartition(context, erase);
  }

  /**
   * Every step can stop and run again. The registry entry goes last, because it names the rest. Returns
   * the error that kept the entry after the data was deleted, and rejects when the data is still there.
   */
  private async deletePartition(
    { subject, storeName }: OpenScopedPersistenceContext,
    erase: ScopedPartitionStorage['erase'],
  ): Promise<Error | undefined> {
    await erase({ subject, storeName });
    const entryError = await this.registry.removeErased(subject);
    if (entryError !== undefined) return entryError;
    this.unfinishedErasures?.delete(subject);
    if (this.failures.delete(subject)) this.notify();
    if (this.lastSelectedPartition?.subject === subject) {
      this.lastSelectedPartition = undefined;
    }
    return undefined;
  }

  private async closeAndReset(): Promise<void> {
    const partition = this.activePartition;
    this.activePartition = undefined;
    await closeAndResetState(partition?.persistence, this.options.resetUserScopedState);
    if (partition !== undefined) await this.recordUse(partition.subject);
    await ignoreFailure(
      this.finishErasures(),
      'an unreadable registry fails the next account that opens',
    );
  }
}
