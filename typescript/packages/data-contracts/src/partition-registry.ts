import { ignoreFailure, withTimeLimit } from '@baukit/async';

import {
  listScopedPersistenceRegistryEntries,
  recordScopedPersistenceErasure,
  removeScopedPersistenceRegistryEntry,
  type ScopedPersistenceDigest,
  type ScopedPersistenceRegistryStore,
} from './identity.js';
import { ownerOfAccount, recordOwnerErasure, recordPartitionUse } from './partition-owner.js';
import type {
  ErasedProfile,
  OpenScopedPersistenceContext,
  TokenAccount,
} from './scoped-lifecycle-contracts.js';

/** The registry only names partitions, so a storage that never answers must not stop their deletion. */
const REGISTRY_TIMEOUT_MS = 5000;

const limited = <T>(work: Promise<T>): Promise<T> => withTimeLimit(work, REGISTRY_TIMEOUT_MS);

interface PartitionRegistryOptions {
  readonly namespace: string;
  readonly registry: ScopedPersistenceRegistryStore;
  readonly digest?: ScopedPersistenceDigest;
}

/** The registry entries of one namespace. Every call rejects when the storage does not answer in time. */
export class PartitionRegistry {
  public constructor(private readonly options: PartitionRegistryOptions) {}

  public entries(): ReturnType<typeof listScopedPersistenceRegistryEntries> {
    return limited(listScopedPersistenceRegistryEntries(this.options));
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
    { account, profileId }: ErasedProfile,
    isKept: (subject: string) => boolean,
  ): Promise<readonly OpenScopedPersistenceContext[]> {
    const owner = await ownerOfAccount(account, this.options);
    if (owner === undefined) return [];
    const refused = { owner, isProfileKnown: profileId !== undefined };
    return limited(
      recordOwnerErasure({
        ...this.options,
        refused,
        isKept: (subject) => isKept(subject) || (profileId !== undefined && subject !== profileId),
      }),
    );
  }

  public async remove(subject: string): Promise<void> {
    await limited(removeScopedPersistenceRegistryEntry({ ...this.options, subject }));
  }
}
