import { ignoreFailure } from '@baukit/async';

import {
  PersistenceRegistryDamagedError,
  isPersistenceRegistryDamagedError,
} from './identity-error.js';
import type { ScopedPersistenceRegistryStore } from './identity.js';
import { parseRegistry, serializeRebuilt, withRegistryLock } from './registry-document.js';
import type { RegistryEntry } from './registry-document.js';

const MAX_REPAIR_ATTEMPTS = 8;

/** Turns on the replacement of a damaged registry. */
export interface DamagedRegistryRepair {
  /**
   * Called after each replacement. The damaged text is under another key of the same storage. The error names no
   * account. Its message says what is lost: the marks of unfinished deletions, the refusals of the server
   * that waited, the owners, and the list of the other accounts.
   */
  readonly report: (error: PersistenceRegistryDamagedError) => void;
}

interface RepairOptions extends DamagedRegistryRepair {
  readonly namespace: string;
  /** The entry of the signed-in account. No other account gets one. */
  readonly signedIn: () => Promise<RegistryEntry | undefined>;
  readonly now?: () => number;
}

type RepairableStore = ScopedPersistenceRegistryStore &
  Required<Pick<ScopedPersistenceRegistryStore, 'setAside'>>;

function canSetAside(store: ScopedPersistenceRegistryStore): store is RepairableStore {
  return store.setAside !== undefined;
}

type StoredText = { readonly text: string | null } & {
  readonly damage?: PersistenceRegistryDamagedError;
};

async function inspect(store: ScopedPersistenceRegistryStore): Promise<StoredText> {
  let text: string | null = null;
  try {
    text = await store.read();
    parseRegistry(text);
    return { text };
  } catch (cause) {
    if (!isPersistenceRegistryDamagedError(cause)) throw cause;
    return { text, damage: cause };
  }
}

function lostWithRegistry(cause: PersistenceRegistryDamagedError): PersistenceRegistryDamagedError {
  return new PersistenceRegistryDamagedError(
    'The list of accounts on this device was damaged and is replaced. Marks of unfinished deletions, refusals ' +
      'and owners are lost. The data of other accounts stays on the device, unlisted, until they sign in.',
    { cause },
  );
}

/**
 * Reads replace a damaged registry with one that names only the signed-in account. Every registry read runs
 * inside the lock, so two tabs replace it once. A failed read is not damage and rejects as before.
 */
export function repairDamagedRegistry(
  store: ScopedPersistenceRegistryStore,
  { namespace, signedIn, report, now }: RepairOptions,
): ScopedPersistenceRegistryStore {
  if (!canSetAside(store)) {
    throw new TypeError('repairDamagedRegistry requires a registry store with setAside.');
  }
  const replace = async (expected: string | null, next: string): Promise<boolean> => {
    if (store.compareAndSet !== undefined) return store.compareAndSet(expected, next);
    await store.write(next);
    return true;
  };
  const read = async (): Promise<string | null> => {
    let stored = await inspect(store);
    for (let attempt = 0; attempt < MAX_REPAIR_ATTEMPTS; attempt += 1) {
      const { damage, text } = stored;
      if (damage === undefined) return text;
      await store.setAside();
      const next = serializeRebuilt(namespace, await signedIn(), now?.() ?? Date.now());
      if (await replace(text, next)) {
        void ignoreFailure(
          Promise.resolve().then(() => {
            report(lostWithRegistry(damage));
          }),
          'the registry is replaced, whether or not the report arrives',
        );
        return next;
      }
      stored = await inspect(store);
    }
    if (stored.damage !== undefined) throw stored.damage;
    return stored.text;
  };
  return {
    read,
    write: (serialized) => store.write(serialized),
    ...(store.compareAndSet === undefined ? {} : { compareAndSet: replace }),
    withLock: (operation) => withRegistryLock(store, operation),
    ...(store.dropAside === undefined
      ? {}
      : { dropAside: () => store.dropAside?.() ?? Promise.resolve() }),
  };
}
