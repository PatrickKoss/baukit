import type { ScopedPersistenceRegistryStore } from './identity.js';
import {
  PersistenceIdentityMismatchError,
  PersistenceRegistryDamagedError,
} from './identity-error.js';

const REGISTRY_VERSION = 1;
const MAX_REGISTRY_UPDATE_ATTEMPTS = 8;

export interface RegistryEntry {
  readonly subject: string;
  readonly storeName: string;
  lastUsedAt?: unknown;
  erasing?: unknown;
  owner?: unknown;
  refused?: unknown;
}

interface RegistryNamespace {
  readonly namespace: string;
  readonly subjects: RegistryEntry[];
}

interface PersistenceRegistry {
  readonly version: typeof REGISTRY_VERSION;
  readonly namespaces: RegistryNamespace[];
  /** The registry replaced a damaged one, so an account without an entry can still have a partition. */
  readonly rebuilt?: unknown;
  /** Milliseconds since the epoch when a damaged registry was replaced. */
  readonly rebuiltAt?: unknown;
  /** The damaged copy that `setAside` wrote has been deleted. */
  asideDropped?: unknown;
}

function emptyRegistry(): PersistenceRegistry {
  return { version: REGISTRY_VERSION, namespaces: [] };
}

/** The text of a registry that replaces a damaged one. */
export function serializeRebuilt(
  namespace: string,
  entry: RegistryEntry | undefined,
  rebuiltAt?: number,
): string {
  const namespaces = entry === undefined ? [] : [{ namespace, subjects: [entry] }];
  const timestamp = rebuiltAt !== undefined && Number.isFinite(rebuiltAt) ? { rebuiltAt } : {};
  return JSON.stringify({ ...emptyRegistry(), rebuilt: true, ...timestamp, namespaces });
}

export function conflictingRegistry(): PersistenceIdentityMismatchError {
  return new PersistenceIdentityMismatchError(
    'Local account ownership metadata is inconsistent; local data was not opened.',
  );
}

function damagedRegistry(detail: string): PersistenceRegistryDamagedError {
  return new PersistenceRegistryDamagedError(undefined, { cause: new TypeError(detail) });
}

/** The error of `JSON.parse` quotes the text, which holds profile IDs, so it is not the cause. */
function parseJson(serialized: string): unknown {
  try {
    return JSON.parse(serialized);
  } catch {
    throw damagedRegistry('the registry is not JSON');
  }
}

function isNewerVersion(version: unknown): boolean {
  return Number.isSafeInteger(version) && Number(version) > REGISTRY_VERSION;
}

export function parseRegistry(serialized: string | null): PersistenceRegistry {
  if (serialized === null) return emptyRegistry();
  const value = parseJson(serialized);
  if (typeof value !== 'object' || value === null) {
    throw damagedRegistry('invalid registry root');
  }
  const version: unknown = Reflect.get(value, 'version');
  if (isNewerVersion(version)) {
    throw new PersistenceIdentityMismatchError(
      'A newer version of the app wrote the local account ownership metadata; local data was not opened.',
    );
  }
  const namespaces: unknown = Reflect.get(value, 'namespaces');
  if (version !== REGISTRY_VERSION || !Array.isArray(namespaces)) {
    throw damagedRegistry('invalid registry root');
  }
  const namespaceNames = new Set<string>();
  const storeNames = new Set<string>();
  for (const candidate of namespaces as unknown[]) {
    validateRegistryNamespace(candidate, namespaceNames, storeNames);
  }
  return value as PersistenceRegistry;
}

function validateRegistryNamespace(
  candidate: unknown,
  names: Set<string>,
  storeNames: Set<string>,
): void {
  if (typeof candidate !== 'object' || candidate === null) {
    throw damagedRegistry('invalid namespace entry');
  }
  const namespace: unknown = Reflect.get(candidate, 'namespace');
  const subjects: unknown = Reflect.get(candidate, 'subjects');
  if (
    typeof namespace !== 'string' ||
    namespace.trim().length === 0 ||
    names.has(namespace) ||
    !Array.isArray(subjects)
  ) {
    throw damagedRegistry('invalid namespace metadata');
  }
  names.add(namespace);

  const subjectNames = new Set<string>();
  for (const entry of subjects) {
    validateRegistrySubject(entry, subjectNames, storeNames);
  }
}

function isBlank(value: unknown): boolean {
  return typeof value !== 'string' || value.trim().length === 0;
}

function validateRegistrySubject(
  entry: unknown,
  subjectNames: Set<string>,
  storeNames: Set<string>,
): void {
  if (typeof entry !== 'object' || entry === null) {
    throw damagedRegistry('invalid subject entry');
  }
  const subject: unknown = Reflect.get(entry, 'subject');
  const storeName: unknown = Reflect.get(entry, 'storeName');
  if (
    typeof subject !== 'string' ||
    typeof storeName !== 'string' ||
    isBlank(subject) ||
    isBlank(storeName)
  ) {
    throw damagedRegistry('invalid subject metadata');
  }
  if (subjectNames.has(subject) || storeNames.has(storeName)) throw conflictingRegistry();
  subjectNames.add(subject);
  storeNames.add(storeName);
}

const registryQueues = new WeakMap<object, Promise<void>>();

export function withRegistryLock<TResult>(
  registry: ScopedPersistenceRegistryStore,
  operation: () => Promise<TResult>,
): Promise<TResult> {
  const previous = registryQueues.get(registry) ?? Promise.resolve();
  const result = previous.then(() => registry.withLock(operation));
  registryQueues.set(
    registry,
    result.then(
      () => undefined,
      () => undefined,
    ),
  );
  return result;
}

interface RegistryUpdate<TResult> {
  readonly result: TResult;
  readonly changed: boolean;
}

/** Re-reads, mutates and writes, retrying when another writer changed the document. */
export async function updateRegistry<TResult>(
  store: ScopedPersistenceRegistryStore,
  mutate: (registry: PersistenceRegistry) => RegistryUpdate<TResult>,
): Promise<TResult> {
  for (let attempt = 0; attempt < MAX_REGISTRY_UPDATE_ATTEMPTS; attempt += 1) {
    const before = await store.read();
    const registry = parseRegistry(before);
    const { result, changed } = mutate(registry);
    if (!changed) return result;
    const next = JSON.stringify(registry);
    if (store.compareAndSet === undefined) {
      await store.write(next);
      return result;
    }
    if (await store.compareAndSet(before, next)) return result;
  }
  throw new PersistenceIdentityMismatchError(
    'Local account ownership metadata kept changing; local data was not opened.',
  );
}

export function findNamespace(
  registry: PersistenceRegistry,
  namespace: string,
): RegistryNamespace | undefined {
  return registry.namespaces.find((candidate) => candidate.namespace === namespace);
}

function findRegistryEntry(
  registry: PersistenceRegistry,
  namespace: string,
  subject: string,
): RegistryEntry | undefined {
  return findNamespace(registry, namespace)?.subjects.find((entry) => entry.subject === subject);
}

/** Whether a registry that replaced a damaged one does not name the account. */
export function isMissingAfterRepair(
  store: ScopedPersistenceRegistryStore,
  namespaceName: string,
  subject: string,
): Promise<boolean> {
  return withRegistryLock(store, () =>
    updateRegistry(store, (document) => {
      const isKnown = findRegistryEntry(document, namespaceName, subject) !== undefined;
      return { result: document.rebuilt === true && !isKnown, changed: false };
    }),
  );
}

/** Adds `entry` to a registry that replaced a damaged one and does not name the account. */
export function restoreRegistryEntry(
  store: ScopedPersistenceRegistryStore,
  namespaceName: string,
  entry: RegistryEntry,
): Promise<void> {
  return withRegistryLock(store, () =>
    updateRegistry(store, (document) => {
      const isKnown = findRegistryEntry(document, namespaceName, entry.subject) !== undefined;
      if (document.rebuilt !== true || isKnown) return { result: undefined, changed: false };
      addRegistryEntry(document, namespaceName, entry);
      return { result: undefined, changed: true };
    }),
  );
}

/** Records that the damaged copy written by `setAside` has been deleted. */
export function markAsideDropped(store: ScopedPersistenceRegistryStore): Promise<void> {
  return updateRegistry(store, (document) => {
    if (document.rebuilt !== true || document.asideDropped === true) {
      return { result: undefined, changed: false };
    }
    document.asideDropped = true;
    return { result: undefined, changed: true };
  });
}

/** Rejects a store name that another account already has. */
export function addRegistryEntry(
  registry: PersistenceRegistry,
  namespaceName: string,
  entry: RegistryEntry,
): void {
  const isTaken = registry.namespaces.some(({ subjects }) =>
    subjects.some(({ storeName }) => storeName === entry.storeName),
  );
  if (isTaken) throw conflictingRegistry();
  const namespace = findNamespace(registry, namespaceName);
  if (namespace === undefined) {
    registry.namespaces.push({ namespace: namespaceName, subjects: [entry] });
  } else {
    namespace.subjects.push(entry);
  }
}

interface RegistryEntryKey {
  readonly namespace: string;
  readonly subject: string;
  readonly registry: ScopedPersistenceRegistryStore;
}

/** Changes the entry of one account. Never adds an account, and returns nothing without one. */
export function updateRegistryEntry<TResult>(
  { namespace, subject, registry }: RegistryEntryKey,
  change: (entry: RegistryEntry) => TResult,
): Promise<TResult | undefined> {
  return withRegistryLock(registry, () =>
    updateRegistry(registry, (document) => {
      const entry = findRegistryEntry(document, namespace, subject);
      if (entry === undefined) return { result: undefined, changed: false };
      return { result: change(entry), changed: true };
    }),
  );
}
