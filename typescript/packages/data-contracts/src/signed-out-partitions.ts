import type { OpenScopedPersistenceContext } from './scoped-lifecycle-contracts.js';
import type { ScopedPersistenceRegistryEntry } from './identity.js';

/** Reads and deletes closed partitions. Spread an adapter's implementation into the lifecycle. */
export interface ScopedPartitionStorage {
  /** Counts the local changes the server has not accepted. Rejects when it can't tell. */
  readonly countUnsentChanges: (context: OpenScopedPersistenceContext) => Promise<number>;
  /** Deletes the partition. Succeeds when an earlier attempt already deleted it. */
  readonly erase: (context: OpenScopedPersistenceContext) => Promise<void>;
}

export type UnsentChanges =
  | { readonly status: 'counted'; readonly count: number }
  | { readonly status: 'unreadable'; readonly cause: unknown };

export interface SignedOutPartition extends ScopedPersistenceRegistryEntry {
  readonly unsentChanges: UnsentChanges;
}

export interface DeleteSignedOutPartitionOptions {
  /** Pass it only after the person agreed to lose changes that never reached the server. */
  readonly discardUnsentChanges?: true;
}

interface DeletedData {
  /**
   * Set when the data is gone and only the registry entry is left. The account stays listed until a
   * later deletion removes the entry.
   */
  readonly entryError?: Error;
}

export type DeleteSignedOutPartitionResult =
  | ({ readonly status: 'deleted' } & DeletedData)
  | { readonly status: 'active' | 'not-found' }
  | { readonly status: 'unsent-changes'; readonly count: number }
  | { readonly status: 'unreadable'; readonly cause: unknown };

export interface PurgeSignedOutPartitionsOptions {
  /** Deletes partitions nobody opened for at least this long. */
  readonly unusedForMs: number;
}

export type KeptPartition = OpenScopedPersistenceContext &
  (
    | { readonly reason: 'recent' }
    | { readonly reason: 'unsent-changes'; readonly count: number }
    | { readonly reason: 'unreadable' | 'delete-failed'; readonly cause: unknown }
  );

export interface PurgeSignedOutPartitionsResult {
  readonly deleted: readonly (OpenScopedPersistenceContext & DeletedData)[];
  readonly kept: readonly KeptPartition[];
}

/** What the lifecycle lends for one serialized run over its closed partitions. */
export interface SignedOutPartitionAccess {
  readonly entries: () => Promise<readonly ScopedPersistenceRegistryEntry[]>;
  readonly isSelected: (subject: string) => boolean;
  readonly countUnsentChanges: ScopedPartitionStorage['countUnsentChanges'] | undefined;
  /** Resolves with the error that kept the registry entry of deleted data. */
  readonly erase: (context: OpenScopedPersistenceContext) => Promise<Error | undefined>;
  readonly recordUse: (subject: string) => Promise<void>;
  readonly dropExpiredDamagedCopy?: (unusedForMs: number) => Promise<void>;
  readonly now: () => number;
}

function deletedData(entryError: Error | undefined): DeletedData {
  return entryError === undefined ? {} : { entryError };
}

async function readUnsentChanges(
  access: SignedOutPartitionAccess,
  { subject, storeName }: OpenScopedPersistenceContext,
): Promise<UnsentChanges> {
  if (access.countUnsentChanges === undefined) {
    return {
      status: 'unreadable',
      cause: new Error('The lifecycle has no countUnsentChanges hook.'),
    };
  }
  try {
    const count = await access.countUnsentChanges({ subject, storeName });
    if (!Number.isSafeInteger(count) || count < 0) {
      throw new TypeError('countUnsentChanges must resolve to a non-negative integer.');
    }
    return { status: 'counted', count };
  } catch (cause) {
    return { status: 'unreadable', cause };
  }
}

async function signedOutEntries(
  access: SignedOutPartitionAccess,
): Promise<readonly ScopedPersistenceRegistryEntry[]> {
  return (await access.entries()).filter(({ subject }) => !access.isSelected(subject));
}

export async function listSignedOut(
  access: SignedOutPartitionAccess,
): Promise<readonly SignedOutPartition[]> {
  const partitions: SignedOutPartition[] = [];
  for (const entry of await signedOutEntries(access)) {
    partitions.push({ ...entry, unsentChanges: await readUnsentChanges(access, entry) });
  }
  return partitions;
}

export async function deleteSignedOut(
  access: SignedOutPartitionAccess,
  subject: string,
  options: DeleteSignedOutPartitionOptions,
): Promise<DeleteSignedOutPartitionResult> {
  if (access.isSelected(subject)) return { status: 'active' };
  const entry = (await access.entries()).find((candidate) => candidate.subject === subject);
  if (entry === undefined) return { status: 'not-found' };
  if (options.discardUnsentChanges !== true) {
    const unsent = await readUnsentChanges(access, entry);
    if (unsent.status === 'unreadable') return unsent;
    if (unsent.count > 0) return { status: 'unsent-changes', count: unsent.count };
  }
  return {
    status: 'deleted',
    ...deletedData(await access.erase({ subject, storeName: entry.storeName })),
  };
}

async function isUnusedFor(
  access: SignedOutPartitionAccess,
  { subject, lastUsedAt }: ScopedPersistenceRegistryEntry,
  unusedForMs: number,
): Promise<boolean> {
  const now = access.now();
  if (lastUsedAt === undefined || lastUsedAt > now) {
    await access.recordUse(subject);
    return false;
  }
  return now - lastUsedAt >= unusedForMs;
}

type PurgedPartition =
  | { readonly kept: KeptPartition }
  | { readonly deleted: PurgeSignedOutPartitionsResult['deleted'][number] };

async function purgeEntry(
  access: SignedOutPartitionAccess,
  entry: ScopedPersistenceRegistryEntry,
  unusedForMs: number,
): Promise<PurgedPartition> {
  const context = { subject: entry.subject, storeName: entry.storeName };
  if (!(await isUnusedFor(access, entry, unusedForMs))) {
    return { kept: { ...context, reason: 'recent' } };
  }
  const unsent = await readUnsentChanges(access, entry);
  if (unsent.status === 'unreadable') {
    return { kept: { ...context, reason: 'unreadable', cause: unsent.cause } };
  }
  if (unsent.count > 0) {
    return { kept: { ...context, reason: 'unsent-changes', count: unsent.count } };
  }
  try {
    return { deleted: { ...context, ...deletedData(await access.erase(context)) } };
  } catch (cause) {
    return { kept: { ...context, reason: 'delete-failed', cause } };
  }
}

export async function purgeSignedOut(
  access: SignedOutPartitionAccess,
  { unusedForMs }: PurgeSignedOutPartitionsOptions,
): Promise<PurgeSignedOutPartitionsResult> {
  if (!Number.isFinite(unusedForMs) || unusedForMs < 0) {
    throw new RangeError('unusedForMs must be a non-negative number of milliseconds.');
  }
  const deleted: PurgeSignedOutPartitionsResult['deleted'][number][] = [];
  const kept: KeptPartition[] = [];
  for (const entry of await signedOutEntries(access)) {
    const result = await purgeEntry(access, entry, unusedForMs);
    if ('kept' in result) kept.push(result.kept);
    else deleted.push(result.deleted);
  }
  await access.dropExpiredDamagedCopy?.(unusedForMs);
  return { deleted, kept };
}
