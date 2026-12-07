import type { MaybePromise } from './contracts.js';
import type { ProfileErasureMarkerStore } from './erasure.js';
import type { PersistenceIdentityMismatchError } from './identity-error.js';
import { isPersistenceIdentityMismatchError, requiredIdentityPart } from './identity-error.js';
import {
  removeScopedPersistenceRegistryEntry,
  resolveScopedStore,
  type ResolveScopedStoreOptions,
  type ScopedPersistenceResolver,
} from './identity.js';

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
  /** Deletes a closed partition. Required by eraseActivePartition and handleProfileErased(subject). */
  readonly erase?: (context: OpenScopedPersistenceContext) => Promise<void>;
  readonly resetUserScopedState: () => MaybePromise<void>;
  /** A marked subject's partition is erased instead of reopened after a crash mid-erasure. */
  readonly erasureMarker?: ProfileErasureMarkerStore;
}

/**
 * Serializes identity transitions, hides stale handles immediately, and only
 * publishes a partition after the product's open/migrate/hydrate hook resolves.
 */
export class ScopedPersistenceLifecycle<TPersistence extends ClosableScopedPersistence> {
  private activePartition: ScopedPersistencePartition<TPersistence> | undefined;
  private lastSelectedPartition: OpenScopedPersistenceContext | undefined;
  private erasedProfile:
    { readonly subject: string; cleanup: ProfileErasureCleanup; error: Error } | undefined;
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
      return Promise.reject(
        new Error('Active partition erasure requires a configured persistence erase hook.'),
      );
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
    let error = new Error('The server profile was erased; sign in again to continue.');
    this.lifecycleState = { status: 'blocked', reason: 'profile-erased', cleanup, error };
    return this.enqueue(async () => {
      const partition =
        this.lastSelectedPartition?.subject === subject ? this.lastSelectedPartition : undefined;
      if (partition !== undefined) this.erasedProfile = { subject, cleanup, error };
      try {
        if (partition !== undefined) await this.closeAndReset();
        if (erase === undefined) {
          throw new Error('Active partition erasure requires a configured persistence erase hook.');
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
        if (revision === this.revision) {
          this.lifecycleState = { status: 'blocked', reason: 'profile-erased', cleanup, error };
        }
      }
    });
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
        this.lifecycleState = {
          status: 'blocked',
          reason: 'profile-erased',
          cleanup: this.erasedProfile.cleanup,
          error: this.erasedProfile.error,
        };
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
      if (revision !== this.revision) return undefined;
      const persistence = await this.options.open(context);
      if (revision !== this.revision) {
        await persistence.close();
        await this.options.resetUserScopedState();
        return undefined;
      }
      const partition = { subject, storeName: resolved.storeName, persistence };
      this.activePartition = partition;
      this.lifecycleState = { status: 'ready', partition };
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

  private async finishMarkedErasure(
    context: OpenScopedPersistenceContext,
    revision: number,
  ): Promise<boolean> {
    const marker = this.options.erasureMarker;
    if (marker === undefined || !(await marker.isMarked(context.subject))) return false;
    const erase = this.options.erase;
    if (erase === undefined) {
      throw new Error('Active partition erasure requires a configured persistence erase hook.');
    }
    await this.erasePartition(context, erase);
    await marker.clear(context.subject);
    const error = new Error('The server profile was erased; sign in again to continue.');
    this.erasedProfile = { subject: context.subject, cleanup: 'complete', error };
    if (revision === this.revision) {
      this.lifecycleState = {
        status: 'blocked',
        reason: 'profile-erased',
        cleanup: 'complete',
        error,
      };
    }
    return true;
  }

  private async erasePartition(
    partition: OpenScopedPersistenceContext,
    erase: NonNullable<ScopedPersistenceLifecycleOptions<TPersistence>['erase']>,
  ): Promise<void> {
    await erase({ subject: partition.subject, storeName: partition.storeName });
    await removeScopedPersistenceRegistryEntry({
      namespace: this.options.namespace,
      subject: partition.subject,
      registry: this.options.registry,
    });
    if (this.lastSelectedPartition?.subject === partition.subject) {
      this.lastSelectedPartition = undefined;
    }
  }

  private async closeAndReset(): Promise<void> {
    const partition = this.activePartition;
    this.activePartition = undefined;
    await this.closePartitionAndReset(partition);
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
