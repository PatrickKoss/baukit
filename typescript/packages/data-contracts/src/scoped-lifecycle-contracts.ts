export type { ErasedProfile, TokenAccount } from '@baukit/api-runtime';

import type { MaybePromise } from './contracts.js';
import type { ProfileErasureMarkerStore } from './erasure-marker.js';
import type { ResolveScopedStoreOptions, ScopedPersistenceResolver } from './identity.js';
import type { DamagedRegistryRepair } from './registry-repair.js';
import type { ScopedPartitionStorage } from './signed-out-partitions.js';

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

export interface ErasedProfileOutcome {
  readonly cleanup: ProfileErasureCleanup;
  readonly error: Error;
}

/** A partition of an erased account whose deletion did not finish. */
export interface FailedErasure {
  readonly subject: string;
  readonly error: Error;
  /** `true` when the data is gone and only the registry entry or the erasure marker is left. */
  readonly dataDeleted: boolean;
}

/**
 * What `handleAccountErased` found on this device.
 *
 * - `erased`: at least one partition is deleted.
 * - `waits-for-close`: the partition of `profileId` is still selected. It goes when it closes, or at the
 *   next start when the app ends before that. A newer token that confirms the profile takes the report back.
 * - `kept`: the account has a partition here that the report does not prove erased. A newer token confirmed
 *   it, or the report has no `profileId` and the partition is selected or was confirmed by another session or
 *   another token of the same second, and this app did not confirm it with the refused token.
 * - `not-found`: nothing here matches. The `profileId` names no partition of this account, no owner is recorded,
 *   or `account` is missing or unreadable. Normal for a repeated report and on another device.
 */
export type AccountErasure = 'erased' | 'waits-for-close' | 'kept' | 'not-found';

export type ScopedPersistenceLifecycleState<TPersistence extends ClosableScopedPersistence> =
  | { readonly status: 'signed-out' }
  | { readonly status: 'initializing'; readonly subject: string }
  | {
      readonly status: 'ready';
      readonly partition: ScopedPersistencePartition<TPersistence>;
    }
  | {
      readonly status: 'blocked';
      /** `registry-damaged`: the stored list of accounts cannot be parsed. See `repairDamagedRegistry`. */
      readonly reason:
        'identity-mismatch' | 'registry-damaged' | 'initialization-failed' | 'session-expired';
      readonly error: Error;
    }
  | {
      readonly status: 'blocked';
      /**
       * The partition of `subject` did not open because an earlier run left its deletion unfinished, and it
       * failed again. The next `selectSubject` tries again.
       */
      readonly reason: 'unfinished-erasure-failed';
      readonly subject: string;
      readonly error: Error;
    }
  | {
      readonly status: 'blocked';
      /**
       * `handleAccountErased` could not delete the partition of `subject`. The next transition tries again.
       * `subject` is missing when neither the report nor the registry names the profile.
       */
      readonly reason: 'account-erasure-failed';
      readonly subject: string | undefined;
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
  /**
   * Replaces a damaged registry instead of blocking every account. The store keeps the damaged text aside, and
   * only the signed-in account gets an entry, with the derived store name. The other partitions stay on the
   * device, unlisted, until their account signs in. Not with `resolveStore`, whose names are not derived.
   */
  readonly repairDamagedRegistry?: DamagedRegistryRepair;
  readonly open: (context: OpenScopedPersistenceContext) => Promise<TPersistence>;
  /** Deletes a closed partition. Every method that erases local data requires it. */
  readonly erase?: ScopedPartitionStorage['erase'];
  /**
   * Deletes only the store that `replaceDamaged` replaces. The account stays, so keep its consent, links and
   * other settings. Pass the `erase` hook when it deletes nothing but the store.
   */
  readonly deleteDamagedStore?: ScopedPartitionStorage['erase'];
  /** Without it every signed-out partition counts as unreadable, so a purge keeps them all. */
  readonly countUnsentChanges?: ScopedPartitionStorage['countUnsentChanges'];
  readonly resetUserScopedState: () => MaybePromise<void>;
  /**
   * After a crash mid-erasure, the first transition erases the partition of every account whose mark is
   * `confirmed`, whoever signs in, also with unsent changes. It never reopens. A mark that is `asked`
   * deletes nothing, because the account may still exist. See `unansweredErasures`.
   */
  readonly erasureMarker?: ProfileErasureMarkerStore;
  /** Milliseconds since the epoch. Defaults to `Date.now`. */
  readonly now?: () => number;
}
