import { ignoreFailure } from '@baukit/async';

import { closeAndResetState } from './close-persistence.js';
import { erasureFailure } from './erasure-errors.js';
import type { PartitionErasures } from './partition-erasures.js';
import type { PartitionRegistry } from './partition-registry.js';
import type {
  ClosableScopedPersistence,
  OpenScopedPersistenceContext,
  ScopedPersistenceLifecycleOptions,
  ScopedPersistencePartition,
} from './scoped-lifecycle-contracts.js';

export interface EraseSelectedProfileAccess<TPersistence extends ClosableScopedPersistence> {
  readonly registry: PartitionRegistry;
  readonly erasures: PartitionErasures;
  readonly erase: ScopedPersistenceLifecycleOptions<TPersistence>['erase'];
  readonly resetUserScopedState: ScopedPersistenceLifecycleOptions<TPersistence>['resetUserScopedState'];
  readonly lastSelectedPartition: OpenScopedPersistenceContext | undefined;
  readonly takeActivePartition: () => ScopedPersistencePartition<TPersistence> | undefined;
  readonly isAnotherRequested: (subject: string) => boolean;
}

/** Returns whether this device had a partition of `subject`. */
export async function eraseSelectedProfile<TPersistence extends ClosableScopedPersistence>(
  access: EraseSelectedProfileAccess<TPersistence>,
  subject: string,
): Promise<boolean> {
  const last = access.lastSelectedPartition;
  const { partition, registryError } =
    last?.subject === subject ? { partition: last } : await access.registry.findErased(subject);
  if (partition === undefined) return false;
  const { erase } = access;
  let dataDeleted = false;
  try {
    if (registryError !== undefined) await erase?.(partition);
    const left = registryError ?? (await closeAndErase(access, partition));
    dataDeleted = left !== undefined && erase !== undefined;
    if (left !== undefined) throw left;
  } catch (cause) {
    if (access.isAnotherRequested(subject)) {
      access.erasures.recordFailure(partition, { error: erasureFailure(cause), dataDeleted });
    }
    throw cause;
  }
  return true;
}

/**
 * The mark starts first, so the next start finishes what stops here. No deletion depends on it. Returns
 * the error of the mark or the registry entry when the data was deleted.
 */
async function closeAndErase<TPersistence extends ClosableScopedPersistence>(
  access: EraseSelectedProfileAccess<TPersistence>,
  partition: OpenScopedPersistenceContext,
): Promise<Error | undefined> {
  const { subject } = partition;
  const { erase, resetUserScopedState } = access;
  const marking = access.registry.markErased(subject);
  const marked = ignoreFailure(marking, 'reported below, after the deletion');
  const active = access.takeActivePartition();
  await closeAndResetState(active?.persistence, resetUserScopedState);
  await marked;
  const marker = access.registry.isMarkedErased(subject);
  if ((await ignoreFailure(marker, 'an unreadable marker counts as set')) !== false) {
    access.erasures.tryAgainLater(partition);
  }
  const entryError =
    erase === undefined ? undefined : await access.erasures.deletePartition(partition, erase);
  return (await marking.then(() => undefined, erasureFailure)) ?? entryError;
}
