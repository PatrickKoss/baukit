import { describe, expect, it } from 'vitest';

import {
  PersistenceRegistryDamagedError,
  SecureStoreScopedPersistenceRegistryStore,
  type SecureItemStore,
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
    removeItem: (key: string) => {
      items.delete(key);
    },
  };
}

function chunkItems(prefix: string, text: string): [string, string][] {
  return [text.slice(0, 500), text.slice(500, 1_000), text.slice(1_000)].map((chunk, index) => [
    `${prefix}.${String(index)}`,
    chunk,
  ]);
}

function version046Items(text: string): Map<string, string> {
  return new Map([...chunkItems(KEY, text), [`${KEY}.chunks`, '3']]);
}

/** Rejects the given storage call and every later one, as if the process had stopped there. */
function crashAtCall(storage: SecureItemStore, step: number) {
  let calls = 0;
  const alive = <TResult>(call: () => Promise<TResult>): Promise<TResult> => {
    calls += 1;
    return calls >= step ? Promise.reject(new Error('crash')) : call();
  };
  return {
    crashed: () => calls >= step,
    storage: {
      getItemAsync: (key: string) => alive(() => storage.getItemAsync(key)),
      setItemAsync: (key: string, value: string) => alive(() => storage.setItemAsync(key, value)),
      deleteItemAsync: (key: string) => alive(() => storage.deleteItemAsync(key)),
    },
  };
}

function secureStorage(stored: ReadonlyMap<string, string> = new Map()) {
  const items = new Map(stored);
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
    expect(storage.items.get(`${KEY}.a.0`)).toBe('a'.repeat(499));
    expect(storage.items.get(`${KEY}.chunks`)).toBe('a.3');

    await registry.write('short');
    await expect(registry.read()).resolves.toBe('short');
    expect([...storage.items.keys()].sort()).toEqual([`${KEY}.b.0`, `${KEY}.chunks`]);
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

    await expect(registry.read()).rejects.toThrow(PersistenceRegistryDamagedError);
  });

  const OLD = 'o'.repeat(1_200);

  it.each([
    ['0.46 chunks', version046Items(OLD)],
    ['one item', new Map([[KEY, OLD]])],
    ['a slot', new Map([...chunkItems(`${KEY}.a`, OLD), [`${KEY}.chunks`, 'a.3']])],
  ])('survives a crash at every step of a write over %s', async (_format, stored) => {
    for (const next of ['n'.repeat(2_200), 'short']) {
      const outcomes = new Set<string>();
      for (let step = 1; ; step += 1) {
        const storage = secureStorage(stored);
        const crashing = crashAtCall(storage, step);
        const write = new SecureStoreScopedPersistenceRegistryStore(crashing.storage, KEY);
        await write.write(next).catch(() => undefined);
        const restarted = new SecureStoreScopedPersistenceRegistryStore(storage, KEY);

        const read = await restarted.read();
        expect([OLD, next]).toContain(read);
        outcomes.add(read === OLD ? 'old' : 'new');

        await restarted.write('after');
        await expect(restarted.read()).resolves.toBe('after');
        expect(storage.items.size).toBe(2);
        if (!crashing.crashed()) break;
      }
      expect([...outcomes]).toEqual(['old', 'new']);
    }
  });

  it('rejects a pointer it does not know', async () => {
    const storage = secureStorage(new Map([[`${KEY}.chunks`, 'c.1']]));
    const registry = new SecureStoreScopedPersistenceRegistryStore(storage, KEY);

    await expect(registry.read()).rejects.toThrow(PersistenceRegistryDamagedError);
  });
});
