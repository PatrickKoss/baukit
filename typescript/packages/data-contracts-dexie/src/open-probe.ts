import { ignoreFailure, withTimeLimit } from '@baukit/async';
import { StorageError, normalizeStorageError } from '@baukit/data-contracts';
import type { DexieOptions } from 'dexie';

const DEFAULT_PROBE_BYTES = 4 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS = 5_000;
const DEFAULT_PROBE_PREFIX = 'baukit-disk-probe-';
const DEFAULT_STALE_AFTER_MS = 60_000;
const DELETE_LIMIT_MS = 1_000;
const PROBE_STORE_NAME = 'probe';
const PROBE_KEY = 'payload';

class ProbeBlockedError extends Error {
  public override readonly name = 'ProbeBlockedError';
}

interface ProbePutRequest {
  readonly error?: unknown;
  onerror: ((event: unknown) => void) | null;
}

interface ProbeObjectStore {
  put(value: unknown, key?: string): ProbePutRequest;
}

interface ProbeTransaction {
  readonly error?: unknown;
  oncomplete: ((event: unknown) => void) | null;
  onerror: ((event: unknown) => void) | null;
  onabort: ((event: unknown) => void) | null;
  objectStore(name: string): ProbeObjectStore;
}

interface ProbeDatabase {
  readonly objectStoreNames: { contains(name: string): boolean };
  createObjectStore(name: string): unknown;
  transaction(storeName: string, mode: 'readwrite'): ProbeTransaction;
  close(): void;
}

interface ProbeOpenRequest {
  readonly result: ProbeDatabase;
  readonly error?: unknown;
  onupgradeneeded: ((event: unknown) => void) | null;
  onblocked: ((event: unknown) => void) | null;
  onerror: ((event: unknown) => void) | null;
  onsuccess: ((event: unknown) => void) | null;
}

interface ProbeDeleteRequest {
  onsuccess: ((event: unknown) => void) | null;
  onerror: ((event: unknown) => void) | null;
  onblocked: ((event: unknown) => void) | null;
}

interface ProbeDatabaseInfo {
  readonly name?: string;
}

export interface ProbeIndexedDBFactory {
  open(name: string, version?: number): ProbeOpenRequest;
  deleteDatabase(name: string): ProbeDeleteRequest;
  databases?: () => Promise<readonly ProbeDatabaseInfo[]>;
}

export interface DexieOpenProbeOptions {
  readonly indexedDB?: DexieOptions['indexedDB'] | ProbeIndexedDBFactory;
  /** Payload size in bytes written to the temporary probe database. Defaults to 4 MiB. */
  readonly probeBytes?: number;
  /** Maximum time in milliseconds until the probe has an answer. Defaults to 5_000 ms. Deleting it adds 1 s at most. */
  readonly timeoutMs?: number;
  /** Prefix for temporary probe database names. Defaults to `baukit-disk-probe-`. */
  readonly probePrefix?: string;
  /** Age in milliseconds after which leftover probe databases from closed tabs are deleted. Defaults to 60_000 ms. */
  readonly staleAfterMs?: number;
  /** Clock returning epoch milliseconds, used for probe naming and stale cleanup. */
  readonly now?: () => number;
}

/**
 * Classifies a failed IndexedDB open. When the failure is an `UnknownError` (for example WebKit's
 * "Unable to open database file on disk"), writes a temporary probe database under a unique name
 * and removes it afterwards. If the probe fails with quota or `UnknownError`, returns a
 * `StorageError` with code `storage_quota_exceeded`; otherwise returns the original failure.
 */
export async function classifyDexieOpenFailure(
  cause: unknown,
  options: DexieOpenProbeOptions = {},
): Promise<unknown> {
  const normalized = normalizeStorageError(cause);
  if (normalized instanceof StorageError && normalized.code === 'storage_quota_exceeded') {
    return normalized;
  }
  if (!hasErrorName(cause, 'UnknownError')) {
    return normalized;
  }

  const factory = resolveFactory(options.indexedDB);
  if (factory === undefined) {
    return normalized;
  }

  const isDiskFull = await runDiskProbe(factory, options);
  if (!isDiskFull) {
    return normalized;
  }
  return new StorageError(
    'storage_quota_exceeded',
    'Storage quota was exceeded; the database could not be opened.',
    { cause },
  );
}

async function runDiskProbe(
  factory: ProbeIndexedDBFactory,
  options: DexieOpenProbeOptions,
): Promise<boolean> {
  const nowMs = (options.now ?? Date.now)();
  const prefix = options.probePrefix ?? DEFAULT_PROBE_PREFIX;
  const name = `${prefix}${String(nowMs)}-${randomSuffix()}`;
  const limit = { isOver: false };

  const probe = async (): Promise<void> => {
    await deleteStaleProbeDatabases(
      factory,
      prefix,
      nowMs,
      options.staleAfterMs ?? DEFAULT_STALE_AFTER_MS,
    );
    const database = await openProbeDatabase(factory, name);
    try {
      if (!limit.isOver) {
        await writeProbePayload(database, options.probeBytes ?? DEFAULT_PROBE_BYTES);
      }
    } finally {
      database.close();
    }
  };

  const outcome = probe().then(
    () => false,
    (failure: unknown) => !(failure instanceof ProbeBlockedError) && isDiskFullProbeError(failure),
  );
  const deleted = outcome.then(() => deleteDatabaseQuietly(factory, name));
  try {
    const isDiskFull = await withTimeLimit(outcome, options.timeoutMs ?? DEFAULT_TIMEOUT_MS);
    await ignoreFailure(
      withTimeLimit(deleted, DELETE_LIMIT_MS),
      'a later probe deletes the database that this one leaves',
    );
    return isDiskFull;
  } catch {
    limit.isOver = true;
    return false;
  }
}

function resolveFactory(candidate: unknown): ProbeIndexedDBFactory | undefined {
  const raw: unknown = candidate ?? Reflect.get(globalThis, 'indexedDB');
  if (typeof raw !== 'object' || raw === null) {
    return undefined;
  }
  if (
    typeof Reflect.get(raw, 'open') !== 'function' ||
    typeof Reflect.get(raw, 'deleteDatabase') !== 'function'
  ) {
    return undefined;
  }
  return raw as ProbeIndexedDBFactory;
}

function isDiskFullProbeError(error: unknown): boolean {
  const normalized = normalizeStorageError(error);
  if (normalized instanceof StorageError && normalized.code === 'storage_quota_exceeded') {
    return true;
  }
  return hasErrorName(error, 'UnknownError');
}

function hasErrorName(cause: unknown, targetName: string): boolean {
  let candidate: unknown = cause;
  const visited = new Set<unknown>();
  while (candidate !== null && candidate !== undefined && !visited.has(candidate)) {
    visited.add(candidate);
    if (errorField(candidate, 'name') === targetName) {
      return true;
    }
    candidate = errorField(candidate, 'cause') ?? errorField(candidate, 'inner');
  }
  return false;
}

function errorField(error: unknown, field: string): unknown {
  return typeof error === 'object' && error !== null ? Reflect.get(error, field) : undefined;
}

function randomSuffix(): string {
  const globalCrypto: unknown = Reflect.get(globalThis, 'crypto');
  if (typeof globalCrypto === 'object' && globalCrypto !== null) {
    const randomUUID: unknown = Reflect.get(globalCrypto, 'randomUUID');
    if (typeof randomUUID === 'function') {
      const value: unknown = Reflect.apply(randomUUID, globalCrypto, []);
      if (typeof value === 'string') {
        return value;
      }
    }
  }
  return Math.random().toString(36).slice(2, 12);
}

function openProbeDatabase(factory: ProbeIndexedDBFactory, name: string): Promise<ProbeDatabase> {
  return new Promise<ProbeDatabase>((resolve, reject) => {
    const request = factory.open(name, 1);
    request.onupgradeneeded = () => {
      const db = request.result;
      if (!db.objectStoreNames.contains(PROBE_STORE_NAME)) {
        db.createObjectStore(PROBE_STORE_NAME);
      }
    };
    request.onblocked = () => {
      reject(new ProbeBlockedError('Disk probe database open was blocked.'));
    };
    request.onerror = () => {
      reject(toError(request.error, 'Disk probe database open failed.'));
    };
    request.onsuccess = () => {
      resolve(request.result);
    };
  });
}

function writeProbePayload(db: ProbeDatabase, probeBytes: number): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    const transaction = db.transaction(PROBE_STORE_NAME, 'readwrite');
    let failure: unknown;
    transaction.oncomplete = () => {
      resolve();
    };
    transaction.onerror = () => {
      reject(toError(failure ?? transaction.error, 'Disk probe write failed.'));
    };
    transaction.onabort = () => {
      reject(toError(failure ?? transaction.error, 'Disk probe transaction aborted.'));
    };
    const request = transaction
      .objectStore(PROBE_STORE_NAME)
      .put(new Uint8Array(probeBytes), PROBE_KEY);
    request.onerror = () => {
      failure = request.error ?? failure;
    };
  });
}

function deleteDatabaseQuietly(factory: ProbeIndexedDBFactory, name: string): Promise<void> {
  return ignoreFailure(
    new Promise<void>((resolve, reject) => {
      const request = factory.deleteDatabase(name);
      request.onsuccess = () => {
        resolve();
      };
      request.onerror = () => {
        reject(new Error('Disk probe delete failed.'));
      };
      request.onblocked = () => {
        resolve();
      };
    }),
    'a later probe deletes the database that this one leaves',
  ).then(() => undefined);
}

async function deleteStaleProbeDatabases(
  factory: ProbeIndexedDBFactory,
  prefix: string,
  nowMs: number,
  staleAfterMs: number,
): Promise<void> {
  if (typeof factory.databases !== 'function') {
    return;
  }
  const entries = await ignoreFailure(
    factory.databases(),
    'without the list, old probe databases stay until the next probe',
  );
  if (entries === undefined) {
    return;
  }
  const staleNames = entries
    .map((entry) => entry.name)
    .filter((name): name is string => {
      if (name?.startsWith(prefix) !== true) {
        return false;
      }
      const timestamp = parseProbeTimestamp(name.slice(prefix.length));
      return timestamp !== undefined && nowMs - timestamp >= staleAfterMs;
    });
  await Promise.all(staleNames.map((name) => deleteDatabaseQuietly(factory, name)));
}

function toError(cause: unknown, fallback: string): Error {
  return cause instanceof Error ? cause : new Error(fallback, { cause });
}

function parseProbeTimestamp(suffix: string): number | undefined {
  const dash = suffix.indexOf('-');
  const raw = dash === -1 ? suffix : suffix.slice(0, dash);
  if (!/^\d+$/.test(raw)) {
    return undefined;
  }
  const value = Number(raw);
  return Number.isSafeInteger(value) ? value : undefined;
}
