import { throwIfAborted } from '@baukit/api-runtime';
import type { MaybePromise } from './contracts.js';
import {
  isPersistenceIdentityMismatchError,
  isPersistenceRegistryDamagedError,
  PersistenceIdentityMismatchError,
  PersistenceRegistryDamagedError,
  requiredIdentityPart,
} from './identity-error.js';
import { lengthPrefixed, sha256 } from './identity-digest.js';
import {
  addRegistryEntry,
  conflictingRegistry,
  findNamespace,
  parseRegistry,
  updateRegistry,
  updateRegistryEntry,
  withRegistryLock,
} from './registry-document.js';

export {
  isPersistenceIdentityMismatchError,
  isPersistenceRegistryDamagedError,
  PersistenceIdentityMismatchError,
  PersistenceRegistryDamagedError,
};

const SCOPED_STORE_PREFIX = 'baukit-scoped-v1-';
const SHA256_HEX_PATTERN = /^[0-9a-f]{64}$/u;

/** Product-selected behavior for a partition after logout. */
export type LocalDataRetention = 'retain' | 'delete' | 'quarantine';

/** Registry persistence kept outside the user-owned domain database. */
export interface ScopedPersistenceRegistryStore {
  read(): Promise<string | null>;
  write(serialized: string): Promise<void>;
  /** Writes `next` only if the stored document still equals `expected`. Preferred over `write`. */
  compareAndSet?(expected: string | null, next: string): Promise<boolean>;
  /**
   * Mutual exclusion with every other tab and store of the same registry, held around each update. Without
   * it two tabs overwrite each other's accounts. `withWebLock` implements it.
   */
  withLock<TResult>(operation: () => Promise<TResult>): Promise<TResult>;
  /**
   * Copies the stored text, also a damaged one, to another key of the same storage and replaces an earlier
   * copy. `repairDamagedRegistry` of the lifecycle requires it.
   */
  setAside?(): Promise<void>;
  /** Deletes the copy that `setAside` wrote, if one exists. */
  dropAside?(): Promise<void>;
}

const processQueues = new Map<string, Promise<void>>();

function inProcessQueue<TResult>(
  name: string,
  operation: () => Promise<TResult>,
): Promise<TResult> {
  const result = (processQueues.get(name) ?? Promise.resolve()).then(operation);
  const settled = result.then(
    () => undefined,
    () => undefined,
  );
  processQueues.set(name, settled);
  void settled.then(() => {
    if (processQueues.get(name) === settled) processQueues.delete(name);
  });
  return result;
}

/**
 * Runs `operation` under a Web Lock named `name`. Without `navigator.locks`, as on a phone, the operations of
 * one name wait for each other in this process.
 */
export function withWebLock<TResult>(
  name: string,
  operation: () => Promise<TResult>,
): Promise<TResult> {
  const navigatorValue: unknown = Reflect.get(globalThis, 'navigator');
  const locks: unknown =
    typeof navigatorValue === 'object' && navigatorValue !== null
      ? Reflect.get(navigatorValue, 'locks')
      : undefined;
  if (typeof locks !== 'object' || locks === null) return inProcessQueue(name, operation);
  const request = Reflect.get(locks, 'request') as unknown;
  if (typeof request !== 'function') return inProcessQueue(name, operation);
  return (request as (name: string, callback: () => Promise<TResult>) => Promise<TResult>).call(
    locks,
    name,
    operation,
  );
}

/** A digest seam for runtimes that install their Web Crypto implementation explicitly. */
export type ScopedPersistenceDigest = (value: string) => Promise<string>;

export interface ResolveScopedStoreOptions {
  readonly namespace: string;
  readonly subject: string;
  readonly registry: ScopedPersistenceRegistryStore;
  readonly digest?: ScopedPersistenceDigest;
}

export interface ResolvedScopedStore {
  readonly storeName: string;
}

/** Product-owned resolver that replaces the derived scoped store name. */
export type ScopedPersistenceResolver = (subject: string) => MaybePromise<ResolvedScopedStore>;

/** Small deterministic registry adapter for tests and non-persistent products. */
export class InMemoryScopedPersistenceRegistryStore implements ScopedPersistenceRegistryStore {
  /** The last text that `setAside` copied. */
  public aside: string | null = null;

  public constructor(private serialized: string | null = null) {}

  public read(): Promise<string | null> {
    return Promise.resolve(this.serialized);
  }

  public write(serialized: string): Promise<void> {
    this.serialized = serialized;
    return Promise.resolve();
  }

  /** The operations on one store object already wait for each other. */
  public withLock<TResult>(operation: () => Promise<TResult>): Promise<TResult> {
    return operation();
  }

  public setAside(): Promise<void> {
    this.aside = this.serialized;
    return Promise.resolve();
  }

  public dropAside(): Promise<void> {
    this.aside = null;
    return Promise.resolve();
  }
}

function canonicalIdentity(namespace: string, subject: string): string {
  return `baukit-scoped-persistence:v1:${lengthPrefixed(namespace)}:${lengthPrefixed(subject)}`;
}

/** Derives an opaque, stable name without disclosing the namespace or OIDC subject. */
export async function deriveScopedStoreName(
  namespace: string,
  subject: string,
  digest: ScopedPersistenceDigest = sha256,
): Promise<string> {
  requiredIdentityPart(namespace, 'Persistence namespace');
  requiredIdentityPart(subject, 'Authenticated subject');
  let hash: string;
  try {
    hash = (await digest(canonicalIdentity(namespace, subject))).toLowerCase();
  } catch (cause) {
    if (isPersistenceIdentityMismatchError(cause)) throw cause;
    throw new PersistenceIdentityMismatchError('The local-data identity digest failed.', { cause });
  }
  if (!SHA256_HEX_PATTERN.test(hash)) {
    throw new PersistenceIdentityMismatchError('The local-data identity digest is invalid.');
  }
  return `${SCOPED_STORE_PREFIX}${hash}`;
}

async function resolveScopedStoreLocked(
  options: ResolveScopedStoreOptions,
): Promise<ResolvedScopedStore> {
  const namespaceName = requiredIdentityPart(options.namespace, 'Persistence namespace');
  const subject = requiredIdentityPart(options.subject, 'Authenticated subject');
  parseRegistry(await options.registry.read());
  const storeName = await deriveScopedStoreName(namespaceName, subject, options.digest ?? sha256);
  return updateRegistry(options.registry, (registry) => {
    const namespace = findNamespace(registry, namespaceName);
    const existing = namespace?.subjects.find((entry) => entry.subject === subject);
    if (existing !== undefined) {
      if (existing.storeName !== storeName) throw conflictingRegistry();
      return { result: { storeName }, changed: false };
    }
    addRegistryEntry(registry, namespaceName, { subject, storeName });
    return { result: { storeName }, changed: true };
  });
}

/** Resolves or atomically records one authenticated subject's local partition. */
export function resolveScopedStore(
  options: ResolveScopedStoreOptions,
): Promise<ResolvedScopedStore> {
  return withRegistryLock(options.registry, () => resolveScopedStoreLocked(options));
}

export interface RemoveScopedPersistenceRegistryEntryOptions {
  readonly namespace: string;
  readonly subject: string;
  readonly registry: ScopedPersistenceRegistryStore;
}

function removeScopedPersistenceRegistryEntryLocked(
  options: RemoveScopedPersistenceRegistryEntryOptions,
): Promise<boolean> {
  const namespaceName = requiredIdentityPart(options.namespace, 'Persistence namespace');
  const subject = requiredIdentityPart(options.subject, 'Authenticated subject');
  return updateRegistry(options.registry, (registry) => {
    const namespace = findNamespace(registry, namespaceName);
    const entryIndex = namespace?.subjects.findIndex((entry) => entry.subject === subject) ?? -1;
    if (namespace === undefined || entryIndex === -1) return { result: false, changed: false };
    namespace.subjects.splice(entryIndex, 1);
    if (namespace.subjects.length === 0) {
      registry.namespaces.splice(registry.namespaces.indexOf(namespace), 1);
    }
    return { result: true, changed: true };
  });
}

/** Removes one subject mapping without exposing serialized registry metadata. */
export function removeScopedPersistenceRegistryEntry(
  options: RemoveScopedPersistenceRegistryEntryOptions,
): Promise<boolean> {
  return withRegistryLock(options.registry, () =>
    removeScopedPersistenceRegistryEntryLocked(options),
  );
}

export interface ScopedPersistenceRegistryEntry extends ResolvedScopedStore {
  readonly subject: string;
  /** Milliseconds since the epoch. Missing when no lifecycle recorded a use yet. */
  readonly lastUsedAt?: number;
  /** The person deleted this account, and the deletion of its local data has not finished. */
  readonly erasing?: true;
}

/** Lists every account of `namespace` that has a local partition on this device. */
export function listScopedPersistenceRegistryEntries(
  options: Pick<ResolveScopedStoreOptions, 'namespace' | 'registry'>,
): Promise<readonly ScopedPersistenceRegistryEntry[]> {
  return withRegistryLock(options.registry, async () => {
    const registry = parseRegistry(await options.registry.read());
    const subjects = findNamespace(registry, options.namespace)?.subjects ?? [];
    return subjects.map(({ subject, storeName, lastUsedAt, erasing }) => ({
      subject,
      storeName,
      ...(typeof lastUsedAt === 'number' ? { lastUsedAt } : {}),
      ...(erasing === true ? { erasing } : {}),
    }));
  });
}

/** Records that `subject`'s partition was in use at `usedAt`. Never adds an account. */
export async function recordScopedPersistenceUse(
  options: RemoveScopedPersistenceRegistryEntryOptions & { readonly usedAt: number },
): Promise<void> {
  await updateRegistryEntry(options, (entry) => {
    entry.lastUsedAt = options.usedAt;
  });
}

/** Records that the deletion of `subject`'s local data started. Never adds an account. */
export async function recordScopedPersistenceErasure(
  options: RemoveScopedPersistenceRegistryEntryOptions,
): Promise<void> {
  await updateRegistryEntry(options, (entry) => {
    entry.erasing = true;
  });
}

/** A source of transition revisions, such as `ScopedPersistenceLifecycle`. */
export interface TransitionRevisionSource {
  readonly transitionRevision: number;
}

export interface SyncAdoptionFence {
  /** Aborts with the caller's signal or once `owned()` reports a lost fence. */
  readonly signal: AbortSignal;
  /** Call before each request; false (and an aborted signal) once ownership moved. */
  owned(): boolean;
}

export interface RecheckServerSubjectOptions<TResult> {
  readonly partitionSubject: string;
  readonly readServerSubject: () => Promise<string>;
  readonly adopt: (fence: SyncAdoptionFence) => MaybePromise<TResult>;
  /** Fails the adoption when the lifecycle transitioned after the recheck started. */
  readonly lifecycle?: TransitionRevisionSource;
  /** Subject whose token the next request would carry; must equal the partition's. */
  readonly tokenSubject?: () => string | undefined;
  readonly signal?: AbortSignal;
}

function identityMoved(options?: ErrorOptions): PersistenceIdentityMismatchError {
  return new PersistenceIdentityMismatchError(
    'The server identity does not match the active local-data partition.',
    options,
  );
}

/**
 * Performs the final subject check before sync adoption or an outbox push, then
 * hands `adopt` a fence bound to the lifecycle revision and the token subject.
 * Rejects with a `PersistenceIdentityMismatchError` when `adopt` fails after the fence was lost,
 * and with a `NetworkError` with `aborted` when the caller's signal aborted before `adopt` ran.
 */
export async function recheckServerSubjectBeforeSyncAdoption<TResult>(
  options: RecheckServerSubjectOptions<TResult>,
): Promise<TResult> {
  requiredIdentityPart(options.partitionSubject, 'Partition subject');
  const revision = options.lifecycle?.transitionRevision;
  const serverSubject = await options.readServerSubject();
  if (serverSubject.trim().length === 0 || serverSubject !== options.partitionSubject) {
    throw identityMoved();
  }
  throwIfAborted(options.signal);
  const controller = new AbortController();
  const stillOwned = (): boolean =>
    options.lifecycle?.transitionRevision === revision &&
    (options.tokenSubject === undefined || options.tokenSubject() === options.partitionSubject);
  if (!stillOwned()) throw identityMoved();
  const forward = (): void => {
    controller.abort(options.signal?.reason);
  };
  options.signal?.addEventListener('abort', forward, { once: true });
  let moved: PersistenceIdentityMismatchError | undefined;
  const fence: SyncAdoptionFence = {
    signal: controller.signal,
    owned: () => {
      if (!controller.signal.aborted && !stillOwned()) {
        moved = identityMoved();
        controller.abort(moved);
      }
      return !controller.signal.aborted;
    },
  };
  try {
    return await options.adopt(fence);
  } catch (cause) {
    throw moved === undefined || cause === moved ? cause : identityMoved({ cause });
  } finally {
    options.signal?.removeEventListener('abort', forward);
  }
}
