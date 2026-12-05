import { describe, expect, it } from 'vitest';

import {
  PersistenceIdentityMismatchError,
  SecureStoreScopedPersistenceRegistryStore,
  WebStorageScopedPersistenceRegistryStore,
} from './index.js';

const KEY = 'demo.registry';

function itemStorage() {
  const items = new Map<string, string>();
  return {
    items,
    getItem: (key: string) => items.get(key) ?? null,
    setItem: (key: string, value: string) => {
      items.set(key, value);
    },
  };
}

function secureStorage() {
  const items = new Map<string, string>();
  return {
    items,
    getItemAsync: (key: string) => Promise.resolve(items.get(key) ?? null),
    setItemAsync: (key: string, value: string) => {
      items.set(key, value);
      return Promise.resolve();
    },
    deleteItemAsync: (key: string) => {
      items.delete(key);
      return Promise.resolve();
    },
  };
}

describe('WebStorageScopedPersistenceRegistryStore', () => {
  it('writes only over the value the caller read', async () => {
    const storage = itemStorage();
    const registry = new WebStorageScopedPersistenceRegistryStore(() => storage, KEY);
    await registry.write('one');

    await expect(registry.compareAndSet('stale', 'two')).resolves.toBe(false);
    await expect(registry.read()).resolves.toBe('one');
    await expect(registry.compareAndSet('one', 'two')).resolves.toBe(true);
    await expect(registry.read()).resolves.toBe('two');
  });

  it('rejects when the browser blocks storage', async () => {
    const registry = new WebStorageScopedPersistenceRegistryStore(() => {
      throw new Error('blocked');
    }, KEY);

    await expect(registry.read()).rejects.toThrow('blocked');
  });
});

describe('SecureStoreScopedPersistenceRegistryStore', () => {
  it('splits a long registry, keeps surrogate pairs whole and removes old chunks', async () => {
    const storage = secureStorage();
    const registry = new SecureStoreScopedPersistenceRegistryStore(storage, KEY);
    const long = `${'a'.repeat(499)}\u{1f600}${'b'.repeat(700)}`;
    await registry.write(long);

    await expect(registry.read()).resolves.toBe(long);
    expect(storage.items.get(`${KEY}.0`)).toBe('a'.repeat(499));
    expect(storage.items.get(`${KEY}.chunks`)).toBe('3');

    await registry.write('short');
    await expect(registry.read()).resolves.toBe('short');
    expect([...storage.items.keys()].sort()).toEqual([`${KEY}.0`, `${KEY}.chunks`]);
  });

  it('reads a registry stored as one item', async () => {
    const storage = secureStorage();
    storage.items.set(KEY, 'whole');
    const registry = new SecureStoreScopedPersistenceRegistryStore(storage, KEY);

    await expect(registry.read()).resolves.toBe('whole');
  });

  it('rejects when a chunk is missing', async () => {
    const storage = secureStorage();
    storage.items.set(`${KEY}.chunks`, '1');
    const registry = new SecureStoreScopedPersistenceRegistryStore(storage, KEY);

    await expect(registry.read()).rejects.toThrow(PersistenceIdentityMismatchError);
  });
});
