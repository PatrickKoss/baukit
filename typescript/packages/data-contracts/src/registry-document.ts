import type { ScopedPersistenceRegistryStore } from './identity.js';
import {
  isPersistenceIdentityMismatchError,
  PersistenceIdentityMismatchError,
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
}

function emptyRegistry(): PersistenceRegistry {
  return { version: REGISTRY_VERSION, namespaces: [] };
}

export function corruptRegistry(cause?: unknown): PersistenceIdentityMismatchError {
  return new PersistenceIdentityMismatchError(
    'Local account ownership metadata is invalid; local data was not opened.',
    cause === undefined ? undefined : { cause },
  );
}

export function parseRegistry(serialized: string | null): PersistenceRegistry {
  if (serialized === null) return emptyRegistry();
  try {
    const value: unknown = JSON.parse(serialized);
    if (
      typeof value !== 'object' ||
      value === null ||
      Reflect.get(value, 'version') !== REGISTRY_VERSION ||
      !Array.isArray(Reflect.get(value, 'namespaces'))
    ) {
      throw new TypeError('invalid registry root');
    }
    const namespaces = Reflect.get(value, 'namespaces') as unknown[];
    const namespaceNames = new Set<string>();
    const storeNames = new Set<string>();
    for (const candidate of namespaces) {
      validateRegistryNamespace(candidate, namespaceNames, storeNames);
    }
    return value as PersistenceRegistry;
  } catch (cause) {
    if (isPersistenceIdentityMismatchError(cause)) throw cause;
    throw corruptRegistry(cause);
  }
}

function validateRegistryNamespace(
  candidate: unknown,
  names: Set<string>,
  storeNames: Set<string>,
): void {
  if (typeof candidate !== 'object' || candidate === null) {
    throw new TypeError('invalid namespace entry');
  }
  const namespace: unknown = Reflect.get(candidate, 'namespace');
  const subjects: unknown = Reflect.get(candidate, 'subjects');
  if (
    typeof namespace !== 'string' ||
    namespace.trim().length === 0 ||
    names.has(namespace) ||
    !Array.isArray(subjects)
  ) {
    throw new TypeError('invalid namespace metadata');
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
    throw new TypeError('invalid subject entry');
  }
  const subject: unknown = Reflect.get(entry, 'subject');
  const storeName: unknown = Reflect.get(entry, 'storeName');
  if (
    typeof subject !== 'string' ||
    typeof storeName !== 'string' ||
    isBlank(subject) ||
    isBlank(storeName) ||
    subjectNames.has(subject) ||
    storeNames.has(storeName)
  ) {
    throw new TypeError('invalid subject metadata');
  }
  subjectNames.add(subject);
  storeNames.add(storeName);
}

const registryQueues = new WeakMap<object, Promise<void>>();

export function withRegistryLock<TResult>(
  registry: ScopedPersistenceRegistryStore,
  operation: () => Promise<TResult>,
): Promise<TResult> {
  const previous = registryQueues.get(registry) ?? Promise.resolve();
  const locked = (): Promise<TResult> =>
    registry.withLock === undefined ? operation() : registry.withLock(operation);
  const result = previous.then(locked);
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
