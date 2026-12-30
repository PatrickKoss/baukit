import { ignoreFailure } from '@baukit/async';

import { closeAndResetState } from './close-persistence.js';
import { DamagedStore, type ReplaceDamagedResult } from './damaged-store.js';
import {
  accountErasureFailure,
  erasureFailure,
  missingEraseHook,
  openingFailure,
  profileErasedError,
  unfinishedErasureFailure,
} from './erasure-errors.js';
import type { PersistenceIdentityMismatchError } from './identity-error.js';
import { requiredIdentityPart } from './identity-error.js';
import { LifecycleState } from './lifecycle-state.js';
import { renewUseWhileOpen } from './open-partition-use.js';
import { PartitionErasures } from './partition-erasures.js';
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
  type SignedOutPartition,
  type SignedOutPartitionAccess,
} from './signed-out-partitions.js';
import { UnansweredErasures } from './unanswered-erasures.js';

/**
 * Serializes identity transitions, hides stale handles immediately, and only
 * publishes a partition after the product's open/migrate/hydrate hook resolves.
 */
export class ScopedPersistenceLifecycle<TPersistence extends ClosableScopedPersistence> {
  private activePartition: ScopedPersistencePartition<TPersistence> | undefined;
  private lastSelectedPartition: OpenScopedPersistenceContext | undefined;
  private transitionTail: Promise<void> = Promise.resolve();
  private revision = 0;
  private readonly states = new LifecycleState<TPersistence>();
  private readonly registry: PartitionRegistry;
  private readonly erasures: PartitionErasures;
  private readonly unanswered: UnansweredErasures;
  private readonly damagedStore: DamagedStore<TPersistence>;

  public constructor(private readonly options: ScopedPersistenceLifecycleOptions<TPersistence>) {
    this.registry = new PartitionRegistry({
      ...options,
      signedInSubject: () => this.activePartition?.subject ?? this.states.requested,
    });
    this.erasures = new PartitionErasures({
      registry: this.registry,
      erase: options.erase,
      isSelected: this.isSelected,
      failuresChanged: this.states.notify,
      deleted: (subject) => {
        if (this.lastSelectedPartition?.subject === subject) this.lastSelectedPartition = undefined;
      },
    });
    this.unanswered = new UnansweredErasures({
      registry: this.registry,
      isSelected: this.isSelected,
      changed: this.states.notify,
    });
    this.damagedStore = new DamagedStore({
      states: this.states,
      revision: () => this.revision,
      startTransition: () => ++this.revision,
      openStore: (context) => options.open(context),
      deleteStore: options.deleteDamagedStore,
      open: (subject, revision) => this.selectSubjectLocked(subject, undefined, revision),
    });
    renewUseWhileOpen({
      state: this.states,
      now: () => this.now(),
      renew: () => this.enqueue(() => this.recordActiveUse()),
    });
  }

  public get state(): ScopedPersistenceLifecycleState<TPersistence> {
    return this.states.current;
  }

  /**
   * Partitions of erased accounts whose last deletion attempt failed. Every transition tries again and
   * calls the `subscribe` listeners when an entry comes or goes.
   */
  public get failedErasures(): readonly FailedErasure[] {
    return this.erasures.failed;
  }

  /**
   * Closed partitions of accounts whose deletion was asked for and never answered, read after a sign-out
   * or a blocked session. A sign-in finds out, or the person deletes the data on this device.
   */
  public get unansweredErasures(): readonly OpenScopedPersistenceContext[] {
    return this.unanswered.partitions;
  }

  /** For a press. Deletes the partitions of `unansweredErasures`, also with unsent changes. */
  public deleteUnansweredErasures(): Promise<void> {
    return this.enqueue(() => this.unanswered.deleteAll(this.eraseClosed));
  }

  /** The server named `subject` in this run of the app, so a deletion it never answered did not happen. */
  public confirmProfileExists(subject: string): Promise<void> {
    return this.enqueue(() => this.registry.dropUnanswered(subject));
  }

  /** Calls `listener` after every state change. Returns a function that stops it. */
  public subscribe(listener: () => void): () => void {
    return this.states.subscribe(listener);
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
    if (account !== undefined) this.registry.remember(subject, account);
    if (this.lifecycleState.status === 'ready' && this.activePartition?.subject === subject) {
      if (account !== undefined) {
        void this.enqueue(() => this.registry.confirmOpen(subject, this.now(), account));
      }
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
      void this.unanswered.refresh();
    });
  }

  /**
   * For a press, after the person agreed to lose what the store holds. Deletes `subject`'s store when its
   * failed opening blocks the lifecycle, and opens an empty one. The account stays registered. A full disk is
   * no damage.
   */
  public replaceDamaged(subject: string): Promise<ReplaceDamagedResult<TPersistence>> {
    requiredIdentityPart(subject, 'Subject of the damaged store');
    return this.enqueue(() => this.damagedStore.replace(subject));
  }

  /** Closes and deletes the active partition, then removes its registry mapping. */
  public eraseActivePartition(): Promise<boolean> {
    const partition = this.current();
    if (partition === undefined) return Promise.resolve(false);
    const erase = this.options.erase;
    if (erase === undefined) return Promise.reject(missingEraseHook());

    const revision = ++this.revision;
    this.activePartition = undefined;
    this.lifecycleState = { status: 'signed-out' };
    return this.enqueue(async () => {
      await closeAndResetState(partition.persistence, this.options.resetUserScopedState);
      const entryError = await this.erasures.erasePartition(partition, erase);
      if (entryError !== undefined) throw entryError;
      if (revision === this.revision) this.lifecycleState = { status: 'signed-out' };
      return true;
    });
  }

  /**
   * Erases `subject`'s partition, also when its opening has not finished or an earlier process opened it.
   * Rejects when the data or its registry entry could not be deleted. While another subject is selected,
   * that one stays open with its state, and a failure is in `failedErasures`. The registry has the erasure
   * before a running transition ends, so the next start finishes it when the app ends first.
   */
  public handleProfileErased(subject: string): Promise<void> {
    requiredIdentityPart(subject, 'Erased subject');
    const erase = this.options.erase;
    if (erase !== undefined) {
      void ignoreFailure(
        this.registry.reportErased(subject),
        'the deletion marks the partition again and reports the error',
      );
    }
    if (this.states.isAnotherRequested(subject)) {
      return this.enqueue(() => this.erasures.eraseUnselected(subject));
    }
    const revision = ++this.revision;
    let cleanup: ProfileErasureCleanup = 'pending';
    let error = profileErasedError();
    this.blockErasedProfile({ cleanup, error });
    return this.enqueue(async () => {
      let hasPartition = true;
      try {
        hasPartition = await this.eraseProfile(subject);
        if (erase === undefined) throw missingEraseHook();
        cleanup = 'complete';
      } catch (cause) {
        cleanup = 'failed';
        error = erasureFailure(cause);
        throw cause;
      } finally {
        if (hasPartition) this.erasures.setOutcome(subject, { cleanup, error });
        if (revision === this.revision) this.blockErasedProfile({ cleanup, error });
      }
    });
  }

  /**
   * Erases the partitions that `erased.account` owns, also when this process never opened them. With a
   * `profileId`, the ID passed to `selectSubject`, only that one. Never the selected one: it goes when it
   * closes if `profileId` names it, else it stays. `AccountErasure` lists the cases. When it fails, it
   * rejects, the state reports `account-erasure-failed` unless another profile is selected, and the next
   * transition tries again. A failure of an earlier account is only in `failedErasures`.
   */
  public handleAccountErased(erased: ErasedProfile): Promise<AccountErasure> {
    const revision = this.revision;
    const reporting = this.erasures.reportAccount(erased, this.isRequested);
    return this.enqueue(async () => {
      try {
        return await this.erasures.eraseAccount(erased, reporting);
      } catch (cause) {
        if (revision === this.revision && this.states.requested === undefined) {
          const subject = this.erasures.subjectOf(cause) ?? erased.profileId;
          this.lifecycleState = accountErasureFailure(subject, cause);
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
    return this.states.current;
  }

  private set lifecycleState(next: ScopedPersistenceLifecycleState<TPersistence>) {
    this.states.current = next;
  }

  private signedOutAccess(): SignedOutPartitionAccess {
    const { countUnsentChanges } = this.options;
    return {
      entries: () => this.registry.entries(),
      isSelected: this.isSelected,
      countUnsentChanges,
      erase: this.eraseClosed,
      recordUse: (subject) => this.recordUse(subject),
      now: () => this.now(),
    };
  }

  private readonly eraseClosed = (
    context: OpenScopedPersistenceContext,
  ): Promise<Error | undefined> => {
    const { erase } = this.options;
    if (erase === undefined) return Promise.reject(missingEraseHook());
    return this.erasures.erasePartition(context, erase);
  };

  private readonly isSelected = (subject: string): boolean =>
    this.activePartition?.subject === subject || this.isRequested(subject);

  private readonly isRequested = (subject: string): boolean => this.states.requested === subject;

  private now(): number {
    return this.options.now?.() ?? Date.now();
  }

  private recordUse(subject: string): Promise<void> {
    return this.registry.recordUse(subject, this.now());
  }

  private async recordActiveUse(): Promise<void> {
    if (this.activePartition !== undefined) await this.recordUse(this.activePartition.subject);
  }

  private closeAndBlock(
    subject: string,
    blocked: ScopedPersistenceLifecycleState<TPersistence>,
  ): Promise<void> {
    requiredIdentityPart(subject, 'Signalled subject');
    if (this.states.isAnotherRequested(subject)) return Promise.resolve();
    const revision = ++this.revision;
    this.lifecycleState = blocked;
    return this.enqueue(async () => {
      await this.closeAndReset();
      if (revision === this.revision) this.lifecycleState = blocked;
      void this.unanswered.refresh();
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
    let isErasing = false;
    try {
      await this.closeAndReset();
      if (revision !== this.revision) return undefined;
      const erased = this.erasures.outcomeOf(subject);
      if (erased !== undefined) {
        this.blockErasedProfile(erased);
        return undefined;
      }
      if (this.lastSelectedPartition?.subject !== subject) this.lastSelectedPartition = undefined;
      const context = await this.registry.resolve(subject);
      if (revision !== this.revision) return undefined;
      this.lastSelectedPartition = context;
      if (
        (await this.isErasureMarked(subject)) ||
        (await this.registry.recordOpening(subject, this.now(), account))
      ) {
        isErasing = true;
        await this.finishErasure(context, revision);
        return undefined;
      }
      if (revision !== this.revision) return undefined;
      const persistence = await this.damagedStore.openStore(context, revision);
      if (revision !== this.revision) {
        await persistence.close();
        await this.options.resetUserScopedState();
        return undefined;
      }
      const partition = { ...context, persistence };
      this.publish(partition);
      return partition;
    } catch (cause) {
      if (revision === this.revision) {
        this.lifecycleState = isErasing
          ? unfinishedErasureFailure(subject, cause)
          : openingFailure(cause);
      }
      throw cause;
    }
  }

  private publish(partition: ScopedPersistencePartition<TPersistence>): void {
    this.activePartition = partition;
    this.erasures.skipEarlierMarks();
    this.lifecycleState = { status: 'ready', partition };
  }

  private blockErasedProfile({ cleanup, error }: ErasedProfileOutcome): void {
    this.lifecycleState = { status: 'blocked', reason: 'profile-erased', cleanup, error };
  }

  private async isErasureMarked(subject: string): Promise<boolean> {
    return this.erasures.isUnfinished(subject) || this.registry.isMarkedErased(subject);
  }

  private async finishErasure(
    context: OpenScopedPersistenceContext,
    revision: number,
  ): Promise<void> {
    const erase = this.options.erase;
    if (erase === undefined) throw missingEraseHook();
    const erased = await this.erasures.finish(context, erase);
    if (revision === this.revision) this.blockErasedProfile(erased);
  }

  /** Returns whether this device had a partition of `subject`. */
  private async eraseProfile(subject: string): Promise<boolean> {
    const last = this.lastSelectedPartition;
    const { partition, registryError } =
      last?.subject === subject ? { partition: last } : await this.registry.findErased(subject);
    if (partition === undefined) return false;
    const { erase } = this.options;
    let dataDeleted = false;
    try {
      if (registryError !== undefined) await erase?.(partition);
      const left = registryError ?? (await this.closeAndErase(partition));
      dataDeleted = left !== undefined && erase !== undefined;
      if (left !== undefined) throw left;
    } catch (cause) {
      if (this.states.isAnotherRequested(subject)) {
        this.erasures.recordFailure(partition, { error: erasureFailure(cause), dataDeleted });
      }
      throw cause;
    }
    return true;
  }

  /**
   * The mark starts first, so the next start finishes what stops here. No deletion depends on it. Returns
   * the error of the mark or the registry entry when the data was deleted.
   */
  private async closeAndErase(partition: OpenScopedPersistenceContext): Promise<Error | undefined> {
    const { subject } = partition;
    const { erase, resetUserScopedState } = this.options;
    const marking = this.registry.markErased(subject);
    const marked = ignoreFailure(marking, 'reported below, after the deletion');
    const active = this.activePartition;
    this.activePartition = undefined;
    await closeAndResetState(active?.persistence, resetUserScopedState);
    await marked;
    const marker = this.registry.isMarkedErased(subject);
    if ((await ignoreFailure(marker, 'an unreadable marker counts as set')) !== false) {
      this.erasures.tryAgainLater(partition);
    }
    const entryError =
      erase === undefined ? undefined : await this.erasures.deletePartition(partition, erase);
    return (await marking.then(() => undefined, erasureFailure)) ?? entryError;
  }

  private async closeAndReset(): Promise<void> {
    const partition = this.activePartition;
    this.activePartition = undefined;
    await closeAndResetState(partition?.persistence, this.options.resetUserScopedState);
    if (partition !== undefined) await this.recordUse(partition.subject);
    await ignoreFailure(
      this.erasures.finishAll(),
      'an unreadable registry fails the next account that opens',
    );
  }
}
