import { ignoreFailure } from '@baukit/async';

import { lengthPrefixed, sha256 } from './identity-digest.js';
import type { ScopedPersistenceDigest, ScopedPersistenceRegistryStore } from './identity.js';
import {
  findNamespace,
  updateRegistry,
  updateRegistryEntry,
  withRegistryLock,
  type RegistryEntry,
} from './registry-document.js';
import type {
  AccountErasure,
  OpenScopedPersistenceContext,
  TokenAccount,
} from './scoped-lifecycle-contracts.js';

/** 128 bits of the digest. Enough to tell the accounts of one device apart. */
const OWNER_ID_HEX_CHARACTERS = 32;

/** The account that confirmed a partition's profile, and the token it did that with. */
export interface PartitionOwner {
  /** Shortened digest of the namespace, the issuer and the subject. */
  readonly id: string;
  readonly tokenIssuedAt: number;
  readonly tokenId: string;
  readonly sessionId?: string | undefined;
}

interface RegistryScope {
  readonly namespace: string;
  readonly registry: ScopedPersistenceRegistryStore;
}

/** Never rejects. An unknown owner only means that an erasure after a restart keeps the partition. */
export async function ownerOfAccount(
  account: TokenAccount | undefined,
  { namespace, digest = sha256 }: { namespace: string; digest?: ScopedPersistenceDigest },
): Promise<PartitionOwner | undefined> {
  if (account === undefined || !isNamed(account)) return undefined;
  const { issuer, subject, tokenIssuedAt, tokenId, sessionId } = account;
  const identity = [namespace, issuer, subject].map(lengthPrefixed).join(':');
  const hash = await ignoreFailure(
    Promise.resolve().then(() => digest(`baukit-partition-owner:v1:${identity}`)),
    'a partition without an owner opens, and only its erasure after a restart is lost',
  );
  if (hash === undefined || !/^[0-9a-f]{64}$/iu.test(hash)) return undefined;
  const id = hash.slice(0, OWNER_ID_HEX_CHARACTERS).toLowerCase();
  return { id, tokenIssuedAt, tokenId, sessionId };
}

function isNamed({ issuer, subject, tokenIssuedAt, tokenId }: TokenAccount): boolean {
  return (
    issuer.trim() !== '' &&
    subject.trim() !== '' &&
    tokenId !== '' &&
    Number.isSafeInteger(tokenIssuedAt)
  );
}

function readOwner(owner: unknown): PartitionOwner | undefined {
  if (typeof owner !== 'object' || owner === null) return undefined;
  const id: unknown = Reflect.get(owner, 'id');
  const tokenIssuedAt: unknown = Reflect.get(owner, 'tokenIssuedAt');
  const tokenId: unknown = Reflect.get(owner, 'tokenId');
  const session: unknown = Reflect.get(owner, 'sessionId');
  const sessionId = typeof session === 'string' ? session : undefined;
  if (typeof id !== 'string' || typeof tokenId !== 'string') return undefined;
  return typeof tokenIssuedAt === 'number' ? { id, tokenIssuedAt, tokenId, sessionId } : undefined;
}

/** An answer to an older token never replaces a newer one. */
function confirmOwner(entry: RegistryEntry, owner: PartitionOwner | undefined): void {
  const recorded = readOwner(entry.owner);
  if (owner === undefined) return;
  if (recorded?.id === owner.id && recorded.tokenIssuedAt > owner.tokenIssuedAt) return;
  entry.owner = owner;
}

/** The newest confirmations of this process, by subject. The registry may have missed them. */
export type ConfirmedOwners = ReadonlyMap<string, PartitionOwner>;

/** The confirmation on record stays in the same second, because another tab may have written it later. */
function confirmMissed(entry: RegistryEntry, confirmed: ConfirmedOwners): void {
  const owner = confirmed.get(entry.subject);
  const recorded = readOwner(entry.owner);
  if (owner === undefined || recorded?.id !== owner.id) return;
  if (owner.tokenIssuedAt > recorded.tokenIssuedAt) entry.owner = owner;
}

/** What `recordPartitionUse` found. Another tab may have deleted the entry in the meantime. */
type PartitionUse = 'recorded' | 'erased' | 'missing';

/**
 * Records a use, the owner when known, and the reports that wait for this partition. An opening with an
 * erasure already on record, which a newer token takes back, marks the partition and returns `erased`.
 */
export async function recordPartitionUse(
  options: RegistryScope & {
    readonly subject: string;
    readonly usedAt: number;
    readonly owner: PartitionOwner | undefined;
    readonly confirmed: ConfirmedOwners;
    readonly reports: readonly RefusedOwner[];
    readonly isOpening: boolean;
  },
): Promise<PartitionUse> {
  const use = await updateRegistryEntry(options, (entry): PartitionUse => {
    entry.lastUsedAt = options.usedAt;
    confirmOwner(entry, options.owner);
    confirmMissed(entry, options.confirmed);
    const isRefused = settleRefusal(entry);
    for (const refused of options.reports) recordRefusal(entry, refused);
    if (!options.isOpening || (!isRefused && entry.erasing !== true)) return 'recorded';
    entry.erasing = true;
    return 'erased';
  });
  return use ?? 'missing';
}

export interface RefusedOwner {
  readonly owner: PartitionOwner;
  readonly profileId: string | undefined;
}

export interface OwnerErasure {
  readonly outcome: AccountErasure;
  readonly erased: readonly OpenScopedPersistenceContext[];
  /** Whether the profile of the report is selected. Undefined when it has no entry. */
  readonly isSelected: boolean | undefined;
}

/**
 * Whether the refused token is about the profile of this entry. A session from before the profile can
 * still renew its token, so with an unknown profile another session decides nothing. `iat` has whole
 * seconds, so a token of the same second counts only when it is the confirming one.
 */
function isErased(entry: RegistryEntry, { owner, profileId }: RefusedOwner): boolean {
  const isProfileKnown = profileId !== undefined;
  const confirmed = readOwner(entry.owner);
  if (confirmed?.id !== owner.id) return false;
  if (!isProfileKnown && isOtherSession(owner, confirmed)) return false;
  if (owner.tokenIssuedAt !== confirmed.tokenIssuedAt) {
    return owner.tokenIssuedAt > confirmed.tokenIssuedAt;
  }
  return isProfileKnown || owner.tokenId === confirmed.tokenId;
}

function isOtherSession(refused: PartitionOwner, confirmed: PartitionOwner): boolean {
  const { sessionId } = confirmed;
  if (sessionId === undefined || refused.sessionId === undefined) return false;
  return sessionId !== refused.sessionId;
}

/** Whether this process confirmed the profile with the refused token, and nobody with a newer one. */
function isOwnConfirmation(
  entry: RegistryEntry,
  { owner }: RefusedOwner,
  confirmed: ConfirmedOwners,
): boolean {
  const own = confirmed.get(entry.subject);
  const recorded = readOwner(entry.owner);
  if (own?.id !== owner.id || recorded?.id !== owner.id) return false;
  return own.tokenId === owner.tokenId && recorded.tokenIssuedAt === owner.tokenIssuedAt;
}

/** Keeps a report about a partition that is still selected, so it survives the end of the app. */
function recordRefusal(entry: RegistryEntry, refused: RefusedOwner): boolean {
  if (refused.profileId === undefined || !isErased(entry, refused)) return false;
  return storeRefusal(entry, refused.owner);
}

function storeRefusal(entry: RegistryEntry, owner: PartitionOwner): boolean {
  const recorded = readOwner(entry.refused);
  if (recorded?.id === owner.id && recorded.tokenIssuedAt >= owner.tokenIssuedAt) return false;
  entry.refused = owner;
  return true;
}

/** Whether the recorded report still holds. Forgets one that a newer token took back. */
function settleRefusal(entry: RegistryEntry): boolean {
  if (entry.refused === undefined) return false;
  const owner = readOwner(entry.refused);
  if (owner !== undefined && isErased(entry, { owner, profileId: entry.subject })) return true;
  delete entry.refused;
  return false;
}

/** Marks and returns every partition that is not selected and whose recorded report still holds. */
export function recordClosedRefusals({
  namespace,
  registry,
  confirmed,
  isSelected,
}: RegistryScope & {
  readonly confirmed: ConfirmedOwners;
  readonly isSelected: (subject: string) => boolean;
}): Promise<readonly OpenScopedPersistenceContext[]> {
  return withRegistryLock(registry, () =>
    updateRegistry(registry, (document) => {
      const closed = (findNamespace(document, namespace)?.subjects ?? []).filter(
        (entry) => entry.refused !== undefined && !isSelected(entry.subject),
      );
      for (const entry of closed) confirmMissed(entry, confirmed);
      const erased = closed.filter(settleRefusal);
      for (const entry of erased) entry.erasing = true;
      return {
        result: erased.map(({ subject, storeName }) => ({ subject, storeName })),
        changed: closed.length > 0,
      };
    }),
  );
}

function erasureOutcome(
  entries: readonly RegistryEntry[],
  erased: readonly RegistryEntry[],
  refused: RefusedOwner,
  isSelected: (subject: string) => boolean,
): AccountErasure {
  if (erased.some(({ subject }) => !isSelected(subject))) return 'erased';
  if (erased.length > 0 && refused.profileId !== undefined) return 'waits-for-close';
  return entries.some((entry) => readOwner(entry.owner)?.id === refused.owner.id)
    ? 'kept'
    : 'not-found';
}

interface OwnerReport extends RegistryScope {
  readonly refused: RefusedOwner;
  readonly confirmed: ConfirmedOwners;
  readonly isSelected: (subject: string) => boolean;
}

/** The entries that a report is about, and those of them that it proves erased. */
function matchReport(
  subjects: readonly RegistryEntry[],
  { refused, confirmed }: OwnerReport,
): { readonly entries: readonly RegistryEntry[]; readonly matching: readonly RegistryEntry[] } {
  const { profileId } = refused;
  const entries = subjects.filter(
    ({ subject }) => profileId === undefined || subject === profileId,
  );
  for (const entry of entries) confirmMissed(entry, confirmed);
  const matching = entries.filter(
    (entry) => isErased(entry, refused) || isOwnConfirmation(entry, refused, confirmed),
  );
  return { entries, matching };
}

/**
 * Stores a report before its deletion can run and returns the subjects it proves erased. A newer token can
 * still take it back. Without a profile ID it says nothing about the selected partition.
 */
export function recordOwnerReport(report: OwnerReport): Promise<readonly string[]> {
  const { namespace, registry, refused, isSelected } = report;
  return withRegistryLock(registry, () =>
    updateRegistry(registry, (document) => {
      const subjects = findNamespace(document, namespace)?.subjects ?? [];
      const reported = matchReport(subjects, report).matching.filter(
        ({ subject }) => refused.profileId !== undefined || !isSelected(subject),
      );
      const stored = reported.filter((entry) => storeRefusal(entry, refused.owner));
      return { result: reported.map(({ subject }) => subject), changed: stored.length > 0 };
    }),
  );
}

/**
 * Marks every erased partition that is not selected in one write and returns them, so a crash cannot
 * lose one. The selected one keeps the report for `recordClosedRefusals`.
 */
export function recordOwnerErasure(report: OwnerReport): Promise<OwnerErasure> {
  const { namespace, registry, refused, isSelected } = report;
  return withRegistryLock(registry, () =>
    updateRegistry(registry, (document) => {
      const { profileId } = refused;
      const subjects = findNamespace(document, namespace)?.subjects ?? [];
      const { entries, matching } = matchReport(subjects, report);
      const erased = matching.filter(({ subject }) => !isSelected(subject));
      const waiting = entries.filter(
        (entry) => isSelected(entry.subject) && recordRefusal(entry, refused),
      );
      const changed = waiting.length > 0 || erased.some((entry) => entry.erasing !== true);
      for (const entry of erased) entry.erasing = true;
      const result = {
        outcome: erasureOutcome(entries, matching, refused, isSelected),
        erased: erased.map(({ subject, storeName }) => ({ subject, storeName })),
        isSelected:
          profileId === undefined || entries.length === 0 ? undefined : isSelected(profileId),
      };
      return { result, changed };
    }),
  );
}
