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
interface PartitionOwner {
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

function readOwner(entry: RegistryEntry): PartitionOwner | undefined {
  const owner = entry.owner;
  if (typeof owner !== 'object' || owner === null) return undefined;
  const id: unknown = Reflect.get(owner, 'id');
  const tokenIssuedAt: unknown = Reflect.get(owner, 'tokenIssuedAt');
  const tokenId: unknown = Reflect.get(owner, 'tokenId');
  const session: unknown = Reflect.get(owner, 'sessionId');
  const sessionId = typeof session === 'string' ? session : undefined;
  if (typeof id !== 'string' || typeof tokenId !== 'string') return undefined;
  return typeof tokenIssuedAt === 'number' ? { id, tokenIssuedAt, tokenId, sessionId } : undefined;
}

/** Records a use and, when known, the owner. An answer to an older token never replaces a newer one. */
export function recordPartitionUse(
  options: RegistryScope & {
    readonly subject: string;
    readonly usedAt: number;
    readonly owner: PartitionOwner | undefined;
  },
): Promise<void> {
  return updateRegistryEntry(options, (entry) => {
    entry.lastUsedAt = options.usedAt;
    const recorded = readOwner(entry);
    const { owner } = options;
    if (owner === undefined) return;
    if (recorded?.id === owner.id && recorded.tokenIssuedAt > owner.tokenIssuedAt) return;
    entry.owner = owner;
  });
}

interface RefusedOwner {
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
  const confirmed = readOwner(entry);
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

function erasureOutcome(
  entries: readonly RegistryEntry[],
  refused: RefusedOwner,
  isSelected: (subject: string) => boolean,
): AccountErasure {
  const erased = entries.filter((entry) => isErased(entry, refused));
  if (erased.some(({ subject }) => !isSelected(subject))) return 'erased';
  if (erased.length > 0 && refused.profileId !== undefined) return 'waits-for-close';
  return entries.some((entry) => readOwner(entry)?.id === refused.owner.id) ? 'kept' : 'not-found';
}

/**
 * Marks every erased partition that is not selected in one write and returns them, so a crash cannot
 * lose one.
 */
export function recordOwnerErasure({
  namespace,
  registry,
  refused,
  isSelected,
}: RegistryScope & {
  readonly refused: RefusedOwner;
  readonly isSelected: (subject: string) => boolean;
}): Promise<OwnerErasure> {
  return withRegistryLock(registry, () =>
    updateRegistry(registry, (document) => {
      const { profileId } = refused;
      const entries = (findNamespace(document, namespace)?.subjects ?? []).filter(
        ({ subject }) => profileId === undefined || subject === profileId,
      );
      const erased = entries.filter(
        (entry) => !isSelected(entry.subject) && isErased(entry, refused),
      );
      const changed = erased.some((entry) => entry.erasing !== true);
      for (const entry of erased) entry.erasing = true;
      const result = {
        outcome: erasureOutcome(entries, refused, isSelected),
        erased: erased.map(({ subject, storeName }) => ({ subject, storeName })),
        isSelected:
          profileId === undefined || entries.length === 0 ? undefined : isSelected(profileId),
      };
      return { result, changed };
    }),
  );
}
