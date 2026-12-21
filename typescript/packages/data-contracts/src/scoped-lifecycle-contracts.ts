import type { MaybePromise } from './contracts.js';
import type { ProfileErasureMarkerStore } from './erasure.js';
import type { ResolveScopedStoreOptions, ScopedPersistenceResolver } from './identity.js';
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

/** A partition of an erased account that is still on this device. */
export interface FailedErasure {
  readonly subject: string;
  readonly error: Error;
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

/** The account a token names. Read it with `unverifiedTokenAccount` from `@baukit/api-runtime`. */
export interface TokenAccount {
  readonly issuer: string;
  readonly subject: string;
  /** `iat` of the token, in seconds. */
  readonly tokenIssuedAt: number;
  /** Tells this token from another one of the same second. */
  readonly tokenId: string;
  readonly sessionId?: string | undefined;
}

/** What a `profile_erased` answer says about the profile that was erased. */
export interface ErasedProfile {
  /** The confirmed profile the refused request started with. Unset when none was confirmed yet. */
  readonly profileId?: string | undefined;
  /** The account of the refused token. Unset for an opaque token. */
  readonly account?: TokenAccount | undefined;
}
