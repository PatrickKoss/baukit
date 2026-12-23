import { ignoreFailure } from '@baukit/async';

import {
  listScopedPersistenceRegistryEntries,
  recordScopedPersistenceErasure,
  removeScopedPersistenceRegistryEntry,
  type ScopedPersistenceDigest,
  type ScopedPersistenceRegistryStore,
} from './identity.js';
import type { ProfileErasureMarkerStore } from './erasure.js';
import { erasureFailure } from './erasure-errors.js';
import { ownerOfAccount, recordOwnerErasure, recordPartitionUse } from './partition-owner.js';
import { limited } from './storage-limit.js';
import type {
  ErasedProfile,
  OpenScopedPersistenceContext,
  TokenAccount,
} from './scoped-lifecycle-contracts.js';

interface PartitionRegistryOptions {
  readonly namespace: string;
  readonly registry: ScopedPersistenceRegistryStore;
  readonly digest?: ScopedPersistenceDigest;
  readonly erasureMarker?: ProfileErasureMarkerStore;
}

/** The registry entries of one namespace. Every call rejects when the storage does not answer in time. */
export class PartitionRegistry {
  /** Reports with a profile ID whose partition was selected or could not be marked. */
  private readonly unmarked = new Set<ErasedProfile>();

  public constructor(private readonly options: PartitionRegistryOptions) {}

  public entries(): ReturnType<typeof listScopedPersistenceRegistryEntries> {
    return limited(listScopedPersistenceRegistryEntries(this.options));
  }

  public async isMarkedErased(subject: string): Promise<boolean> {
    const { erasureMarker } = this.options;
    return erasureMarker !== undefined && (await limited(erasureMarker.isMarked(subject)));
  }

  /**
   * Names an account with an erasure marker as erased in the registry too, and returns whether it has one.
   * An unreadable marker returns `undefined`. That stops no deletion, but nobody may open the partition.
   */
  public async copyMarker(subject: string): Promise<boolean | undefined> {
    const marked = await ignoreFailure(
      this.isMarkedErased(subject),
      'the next account that opens this partition reads the marker again',
    );
    if (marked === true) {
      await ignoreFailure(
        this.markErased(subject),
        'the erasure marker already names this partition',
      );
    }
    return marked;
  }

  /** The partitions whose deletion began and did not finish. */
  public async unfinishedErasures(): Promise<Map<string, OpenScopedPersistenceContext>> {
    const unfinished = new Map<string, OpenScopedPersistenceContext>();
    for (const { subject, storeName, erasing } of await this.entries()) {
      if (erasing === true || (await this.isMarkedErased(subject))) {
        unfinished.set(subject, { subject, storeName });
      }
    }
    return unfinished;
  }

  public async recordUse(subject: string, usedAt: number, account?: TokenAccount): Promise<void> {
    const owner = await ownerOfAccount(account, this.options);
    await ignoreFailure(
      limited(recordPartitionUse({ ...this.options, subject, usedAt, owner })),
      'an old or missing time only delays the purge, and a missing owner only keeps a partition',
    );
  }

  public markErased(subject: string): Promise<void> {
    return limited(recordScopedPersistenceErasure({ ...this.options, subject }));
  }

  /** Marks and returns the partitions of the account, except those that `isKept` names. */
  public async markAccountErased(
    erased: ErasedProfile,
    isKept: (subject: string) => boolean,
  ): Promise<readonly OpenScopedPersistenceContext[]> {
    const { account, profileId } = erased;
    const owner = await ownerOfAccount(account, this.options);
    if (owner === undefined) return [];
    const refused = { owner, isProfileKnown: profileId !== undefined };
    if (profileId === undefined) {
      return limited(recordOwnerErasure({ ...this.options, refused, isKept }));
    }
    this.unmarked.add(erased);
    let keptByUpdate: boolean | undefined;
    const marked = await limited(
      recordOwnerErasure({
        ...this.options,
        refused,
        isKept: (subject) => {
          if (subject !== profileId) return true;
          keptByUpdate = isKept(subject);
          return keptByUpdate;
        },
      }),
    );
    if (!(keptByUpdate ?? isKept(profileId))) this.unmarked.delete(erased);
    return marked;
  }

  /**
   * Marks and returns the partitions that `markAccountErased` had to leave and that are closed now. One
   * that cannot be marked stays for the next call.
   */
  public async markClosed(
    isKept: (subject: string) => boolean,
  ): Promise<readonly OpenScopedPersistenceContext[]> {
    const closed = [...this.unmarked].filter(
      ({ profileId }) => profileId !== undefined && !isKept(profileId),
    );
    const marked = closed.map((erased) =>
      ignoreFailure(this.markAccountErased(erased, isKept), 'the next transition tries again'),
    );
    return (await Promise.all(marked)).flatMap((contexts) => contexts ?? []);
  }

  /** Forgets a partition whose data is deleted. Returns the error that kept the marker or the entry. */
  public async removeErased(subject: string): Promise<Error | undefined> {
    try {
      const { erasureMarker } = this.options;
      if (erasureMarker !== undefined) await limited(erasureMarker.clear(subject));
      await limited(removeScopedPersistenceRegistryEntry({ ...this.options, subject }));
      return undefined;
    } catch (cause) {
      return erasureFailure(cause);
    }
  }
}
