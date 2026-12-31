import { afterEach, describe, expect, it, vi } from 'vitest';

import {
  KeyValueScopedPersistenceRegistryStore,
  listScopedPersistenceRegistryEntries,
  resolveScopedStore,
  type ScopedPersistenceRegistryStore,
  SecureStoreScopedPersistenceRegistryStore,
} from './index.js';

const KEY = 'demo.registry';
const STORAGE_DELAY_MS = 5;

function slowStorage() {
  const items = new Map<string, string>();
  const slow = async <TResult>(work: () => TResult): Promise<TResult> => {
    await new Promise((resolve) => setTimeout(resolve, STORAGE_DELAY_MS));
    return work();
  };
  const get = (key: string) => slow(() => items.get(key) ?? null);
  const set = (key: string, value: string) => slow(() => void items.set(key, value));
  const remove = (key: string) => slow(() => void items.delete(key));
  return {
    keyValue: { get, set, delete: remove },
    secure: {
      getItemAsync: get,
      setItemAsync: set,
      deleteItemAsync: remove,
    },
  };
}

type OpenTab = () => ScopedPersistenceRegistryStore;
const stores: readonly (readonly [string, () => OpenTab])[] = [
  [
    'key-value storage',
    () => {
      const { keyValue } = slowStorage();
      return () => new KeyValueScopedPersistenceRegistryStore(keyValue, KEY);
    },
  ],
  [
    'SecureStore',
    () => {
      const { secure } = slowStorage();
      return () => new SecureStoreScopedPersistenceRegistryStore(secure, KEY);
    },
  ],
];

afterEach(() => {
  vi.unstubAllGlobals();
});

async function registerInTwoTabs(openTab: OpenTab): Promise<readonly string[]> {
  await Promise.all(
    ['profile-a', 'profile-b'].map((subject) =>
      resolveScopedStore({ namespace: 'demo', subject, registry: openTab() }),
    ),
  );
  const entries = await listScopedPersistenceRegistryEntries({
    namespace: 'demo',
    registry: openTab(),
  });
  return entries.map(({ subject }) => subject);
}

describe.each(stores)('two stores over one %s', (_name, device) => {
  it('keep the accounts of both without Web Locks', async () => {
    vi.stubGlobal('navigator', {});
    await expect(registerInTwoTabs(device())).resolves.toEqual(['profile-a', 'profile-b']);
  });

  it('take the Web Lock of the registry', async () => {
    let tail: Promise<unknown> = Promise.resolve();
    const request = vi.fn((_name: string, operation: () => Promise<unknown>) => {
      const run = tail.then(operation);
      tail = run;
      return run;
    });
    vi.stubGlobal('navigator', { locks: { request } });

    await expect(registerInTwoTabs(device())).resolves.toEqual(['profile-a', 'profile-b']);
    expect(new Set(request.mock.calls.map(([name]) => name))).toEqual(new Set([KEY]));
  });

  it('go on after an update that failed', async () => {
    vi.stubGlobal('navigator', {});
    const openTab = device();
    const failed = openTab().withLock(() => Promise.reject(new Error('disk')));
    const next = openTab().withLock(() => Promise.resolve('next'));

    await expect(failed).rejects.toThrow('disk');
    await expect(next).resolves.toBe('next');
  });
});
