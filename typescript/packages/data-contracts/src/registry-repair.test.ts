import { describe, expect, it, vi } from 'vitest';

import {
  deriveScopedStoreName,
  InMemoryScopedPersistenceRegistryStore,
  KeyValueScopedPersistenceRegistryStore,
  type ScopedPersistenceLifecycleOptions,
  type ScopedPersistenceRegistryStore,
  SecureStoreScopedPersistenceRegistryStore,
  WebStorageScopedPersistenceRegistryStore,
} from './index.js';
import {
  account,
  DAY,
  device,
  deviceWithTwoAccounts,
  NAMESPACE,
} from './test-support/accounts-on-device.js';

const KEY = 'demo.registry';
const DAMAGED = '{"version":1,"namespaces":[{"namespace":"exa';
const FAR_FUTURE = Number.MAX_SAFE_INTEGER;

function items(entries: readonly (readonly [string, string])[]) {
  const stored = new Map(entries);
  const get = (key: string) => Promise.resolve(stored.get(key) ?? null);
  const set = (key: string, value: string) => Promise.resolve(void stored.set(key, value));
  const remove = (key: string) => Promise.resolve(void stored.delete(key));
  return {
    stored,
    keyValue: { get, set, delete: remove },
    web: {
      getItem: (key: string) => stored.get(key) ?? null,
      setItem: (key: string, value: string) => void stored.set(key, value),
      removeItem: (key: string) => void stored.delete(key),
    },
    secure: {
      getItemAsync: get,
      setItemAsync: set,
      deleteItemAsync: remove,
    },
  };
}

interface DamagedStorage {
  readonly open: () => ScopedPersistenceRegistryStore;
  readonly stored: ReadonlyMap<string, string>;
}

const damagedStorages: readonly (readonly [string, () => DamagedStorage])[] = [
  [
    'Web Storage',
    () => {
      const { web, stored } = items([[KEY, DAMAGED]]);
      return { stored, open: () => new WebStorageScopedPersistenceRegistryStore(() => web, KEY) };
    },
  ],
  [
    'a key-value storage',
    () => {
      const { keyValue, stored } = items([[KEY, DAMAGED]]);
      return { stored, open: () => new KeyValueScopedPersistenceRegistryStore(keyValue, KEY) };
    },
  ],
  ...(
    [
      ['a damaged text', [`${KEY}.a.0`, DAMAGED], [`${KEY}.chunks`, 'a.1']],
      ['a missing chunk', [`${KEY}.b.1`, DAMAGED], [`${KEY}.chunks`, 'b.2']],
      ['a damaged pointer', [`${KEY}.b.0`, DAMAGED], [`${KEY}.chunks`, '?']],
    ] as const
  ).map(
    ([damage, ...entries]) =>
      [
        `SecureStore with ${damage}`,
        () => {
          const { secure, stored } = items(entries);
          return {
            stored,
            open: () => new SecureStoreScopedPersistenceRegistryStore(secure, KEY),
          };
        },
      ] as const,
  ),
];

function repairing(report = vi.fn<(error: Error) => void>()) {
  return { report, options: { repairDamagedRegistry: { report } } };
}

/** Two accounts have data here, and then the registry breaks. */
async function damagedDevice() {
  const disk = await deviceWithTwoAccounts();
  await disk.registry.write(DAMAGED);
  const { report, options } = repairing();
  const start = (more: Parameters<typeof disk.start>[0] = {}) =>
    disk.start({ ...options, ...more });
  const subjects = () => [...disk.partitions.values()].sort();
  return { ...disk, start, report, subjects };
}

describe.each(damagedStorages)('a damaged registry in %s', (_name, makeStorage) => {
  it('opens the signed-in account with its derived store and keeps the text aside', async () => {
    const { open, stored } = makeStorage();
    const { report, options } = repairing();
    const start = () => device().start({ ...options, registry: open() });

    const app = start();
    const partition = await app.selectSubject('profile-a');

    expect(app.state.status).toBe('ready');
    expect(partition?.storeName).toBe(await deriveScopedStoreName(NAMESPACE, 'profile-a'));
    const aside = [...stored].filter(([key]) => key.startsWith(`${KEY}.damaged`));
    expect(aside.map(([, value]) => value).join('')).toContain('exa');
    await start().selectSubject('profile-a');
    expect(report).toHaveBeenCalledOnce();
    expect(report.mock.calls[0]?.[0]).toMatchObject({ code: 'persistence_registry_damaged' });
  });

  it('leaves nothing of the damaged text after an account is erased', async () => {
    const { open, stored } = makeStorage();
    const app = device().start({ ...repairing().options, registry: open() });
    await app.selectSubject('profile-a');
    expect([...stored.keys()].some((key) => key.includes('damaged'))).toBe(true);

    await app.handleProfileErased('profile-b');

    expect([...stored.keys()].filter((key) => key.includes('damaged'))).toEqual([]);
  });

  it('blocks with its own reason without the option and changes nothing', async () => {
    const { open, stored } = makeStorage();
    const before = [...stored];
    const app = device().start({ registry: open() });

    await expect(app.selectSubject('profile-a')).rejects.toMatchObject({
      code: 'persistence_registry_damaged',
    });

    expect(app.state).toMatchObject({ status: 'blocked', reason: 'registry-damaged' });
    expect([...stored]).toEqual(before);
  });
});

describe('the other accounts of a repaired registry', () => {
  it('are not listed, purged or deleted, and come back when they sign in', async () => {
    const { start, subjects } = await damagedDevice();
    const app = start({ countUnsentChanges: () => Promise.resolve(0), now: () => FAR_FUTURE });
    await app.selectSubject('profile-a');

    expect(await app.listSignedOutPartitions()).toEqual([]);
    expect(await app.purgeSignedOutPartitions({ unusedForMs: 0 })).toEqual({
      deleted: [],
      kept: [],
    });
    expect(await app.deleteSignedOutPartition('profile-b')).toEqual({ status: 'not-found' });
    expect(subjects()).toEqual(['profile-a', 'profile-b']);

    await app.selectSubject('profile-b');
    expect(app.state).toMatchObject({ status: 'ready', partition: { subject: 'profile-b' } });
    expect((await app.listSignedOutPartitions()).map(({ subject }) => subject)).toEqual([
      'profile-a',
    ]);
  });

  it('are deleted when the server refuses them by profile', async () => {
    const { start, subjects, left } = await damagedDevice();

    await start().handleProfileErased('profile-b');

    expect(subjects()).toEqual(['profile-a']);
    await start().selectSubject('profile-a');
    expect(await left()).toEqual(['profile-a']);
  });

  it('are deleted when the server refuses their token and names the profile', async () => {
    const { start, subjects } = await damagedDevice();
    const app = start();
    await app.selectSubject('profile-a', account('a', DAY));

    await expect(
      app.handleAccountErased({ profileId: 'profile-b', account: account('b', DAY + 1) }),
    ).resolves.toBe('erased');

    expect(subjects()).toEqual(['profile-a']);
    expect(app.state).toMatchObject({ status: 'ready', partition: { subject: 'profile-a' } });
  });

  it('are deleted at the next start when the first deletion failed', async () => {
    const { start, subjects } = await damagedDevice();
    const broken = start({ erase: () => Promise.reject(new Error('busy')) });
    await expect(broken.handleProfileErased('profile-b')).rejects.toThrow('busy');
    expect(broken.state).toMatchObject({ reason: 'profile-erased', cleanup: 'failed' });

    await start().selectSubject('profile-a');

    expect(subjects()).toEqual(['profile-a']);
  });
});

describe('the signed-in account of a damaged registry', () => {
  it.each(['eraseActivePartition', 'handleProfileErased'] as const)(
    'can be deleted with %s when the registry breaks while it is open',
    async (method) => {
      const { start, registry, subjects } = await damagedDevice();
      const app = start();
      await app.selectSubject('profile-a');
      await registry.write(DAMAGED);

      await app[method]('profile-a');

      expect(subjects()).toEqual(['profile-b']);
      expect(app.failedErasures).toEqual([]);
    },
  );

  it('keeps its owner, so a later start finds it by the refused token', async () => {
    const { start, registry, subjects } = await damagedDevice();
    const app = start();
    await app.selectSubject('profile-a', account('a', DAY));
    await registry.write(DAMAGED);
    await app.listSignedOutPartitions();

    await start().handleAccountErased({ account: account('a', DAY + 1) });

    expect(subjects()).toEqual(['profile-b']);
  });

  it('opens although the report throws', async () => {
    const { start } = await damagedDevice();
    const report = () => {
      throw new Error('telemetry');
    };
    const app = start({ repairDamagedRegistry: { report } });

    await expect(app.selectSubject('profile-a')).resolves.toBeDefined();
  });

  it('is reported without the name of an account', async () => {
    const { start, registry, report } = await damagedDevice();
    await registry.write('profile-secret');
    await start().selectSubject('profile-a');

    const error = report.mock.calls[0]?.[0];
    const texts: string[] = [];
    for (let cause: unknown = error; cause instanceof Error; cause = cause.cause) {
      texts.push(cause.message);
    }
    expect(texts[0]).toMatch(/unfinished deletions, refusals and owners are lost/u);
    expect(texts.join(' ')).not.toMatch(/profile-/u);
  });
});

describe('what the repair leaves alone', () => {
  const store = (letter: string) => `baukit-scoped-v1-${letter.repeat(64)}`;
  const registryOf = (...subjects: readonly { subject: string; storeName: string }[]) =>
    JSON.stringify({ version: 1, namespaces: [{ namespace: NAMESPACE, subjects }] });

  it.each([
    [
      'one store for two accounts',
      registryOf(
        { subject: 'profile-b', storeName: store('b') },
        { subject: 'profile-c', storeName: store('b') },
      ),
    ],
    ['another store for the account', registryOf({ subject: 'profile-a', storeName: store('b') })],
    ['a newer version', JSON.stringify({ version: 2, namespaces: [] })],
  ])('blocks on %s', async (_case, text) => {
    const { report, options } = repairing();
    const registry = new InMemoryScopedPersistenceRegistryStore(text);
    const app = device().start({ ...options, registry });

    await expect(app.selectSubject('profile-a')).rejects.toMatchObject({
      code: 'persistence_identity_mismatch',
    });

    expect(app.state).toMatchObject({ reason: 'identity-mismatch' });
    await expect(registry.read()).resolves.toBe(text);
    expect(report).not.toHaveBeenCalled();
  });

  it('marks a deletion before anything slow, so it never lands after the next sign-in', async () => {
    const { start, registry } = await deviceWithTwoAccounts();
    const { options } = repairing();
    let isStuck = false;
    const app = start({
      ...options,
      digest: (value) =>
        isStuck
          ? new Promise<never>(() => undefined)
          : Promise.resolve(value.length.toString(16).padStart(64, '0')),
      erase: () => new Promise<never>(() => undefined),
    });
    await app.selectSubject('profile-c');
    isStuck = true;

    void app.handleProfileErased('profile-c');

    await vi.waitFor(async () => {
      expect(await registry.read()).toContain('"erasing":true');
    });
  });

  it('retries after a read that failed', async () => {
    const { start, registry, left } = await deviceWithTwoAccounts();
    const { report, options } = repairing();
    const app = start(options);
    const read = vi.spyOn(registry, 'read').mockRejectedValue(new Error('busy'));
    await expect(app.selectSubject('profile-a')).rejects.toThrow('busy');
    expect(app.state).toMatchObject({ reason: 'initialization-failed' });
    read.mockRestore();

    await app.selectSubject('profile-a');

    expect(app.state.status).toBe('ready');
    expect(await left()).toEqual(['profile-a', 'profile-b']);
    expect(report).not.toHaveBeenCalled();
    expect(registry.aside).toBeNull();
  });

  it('keeps the damaged text when it cannot be set aside', async () => {
    const { start, registry } = await damagedDevice();
    vi.spyOn(registry, 'setAside').mockRejectedValue(new Error('disk full'));
    const app = start();

    await expect(app.selectSubject('profile-a')).rejects.toThrow('disk full');

    expect(app.state).toMatchObject({ reason: 'initialization-failed' });
    await expect(registry.read()).resolves.toBe(DAMAGED);
  });

  it('needs derived store names and a store that can set the text aside', () => {
    const { options } = repairing();
    const start = (more: Partial<ScopedPersistenceLifecycleOptions<never>>) => () =>
      device().start({ ...options, ...more });
    const memory = new InMemoryScopedPersistenceRegistryStore();
    const registry: ScopedPersistenceRegistryStore = {
      read: () => memory.read(),
      write: (serialized) => memory.write(serialized),
      withLock: (operation) => operation(),
    };

    expect(start({ registry })).toThrow(TypeError);
    expect(start({ resolveStore: (subject) => ({ storeName: subject }) })).toThrow(TypeError);
  });
});

it('repairs once for two tabs that start together', async () => {
  const { start, report, left, registry } = await damagedDevice();

  await Promise.all([start().selectSubject('profile-a'), start().selectSubject('profile-b')]);

  expect(report).toHaveBeenCalledOnce();
  expect(registry.aside).toBe(DAMAGED);
  expect(await left()).toEqual(['profile-a', 'profile-b']);
});

describe('removing the damaged copy', () => {
  function keyValueDevice() {
    const stored = new Map<string, string>([[KEY, DAMAGED]]);
    const remove = vi.fn<(key: string) => Promise<void>>((key) => {
      stored.delete(key);
      return Promise.resolve();
    });
    const storage = {
      get: (key: string) => Promise.resolve(stored.get(key) ?? null),
      set: (key: string, value: string) => {
        stored.set(key, value);
        return Promise.resolve();
      },
      delete: remove,
    };
    const registry = new KeyValueScopedPersistenceRegistryStore(storage, KEY);
    const { report, options } = repairing();
    let time = DAY;
    const disk = device();
    const start = (more: Parameters<typeof disk.start>[0] = {}) =>
      disk.start({
        ...options,
        registry,
        now: () => time,
        countUnsentChanges: () => Promise.resolve(0),
        ...more,
      });
    return {
      stored,
      remove,
      registry,
      report,
      start,
      advance: (ms: number) => {
        time += ms;
      },
    };
  }

  it('deletes the damaged copy after a successful account erasure and keeps it when erasure fails', async () => {
    const { stored, start } = keyValueDevice();
    const app = start({ erase: () => Promise.reject(new Error('busy')) });
    await app.selectSubject('profile-a');
    expect(stored.has(`${KEY}.damaged`)).toBe(true);

    await expect(app.handleProfileErased('profile-b')).rejects.toThrow('busy');
    expect(stored.has(`${KEY}.damaged`)).toBe(true);

    await start().handleProfileErased('profile-b');
    expect(stored.has(`${KEY}.damaged`)).toBe(false);
  });

  it('deletes the damaged copy when purgeSignedOutPartitions runs after retention', async () => {
    const { stored, start, advance } = keyValueDevice();
    const app = start();
    await app.selectSubject('profile-a');
    expect(stored.has(`${KEY}.damaged`)).toBe(true);

    advance(DAY - 1);
    await app.purgeSignedOutPartitions({ unusedForMs: DAY });
    expect(stored.has(`${KEY}.damaged`)).toBe(true);

    advance(1);
    await app.purgeSignedOutPartitions({ unusedForMs: DAY });
    expect(stored.has(`${KEY}.damaged`)).toBe(false);
  });

  it('deletes the damaged copy on purge when an older rebuilt registry has no timestamp', async () => {
    const { stored, start } = keyValueDevice();
    stored.set(KEY, JSON.stringify({ version: 1, rebuilt: true, namespaces: [] }));
    stored.set(`${KEY}.damaged`, DAMAGED);
    const app = start();

    await app.purgeSignedOutPartitions({ unusedForMs: DAY });
    expect(stored.has(`${KEY}.damaged`)).toBe(false);
  });

  it('reports a failed dropAside without failing erasure or purge, and retries on the next purge', async () => {
    const { stored, remove, report, start } = keyValueDevice();
    const app = start();
    await app.selectSubject('profile-a');
    report.mockClear();

    remove.mockRejectedValueOnce(new Error('locked'));
    await expect(app.handleProfileErased('profile-b')).resolves.toBeUndefined();
    expect(stored.has(`${KEY}.damaged`)).toBe(true);
    expect(report).toHaveBeenCalledOnce();
    expect(report.mock.calls[0]?.[0]).toMatchObject({ code: 'persistence_registry_damaged' });

    await app.purgeSignedOutPartitions({ unusedForMs: DAY });
    expect(stored.has(`${KEY}.damaged`)).toBe(false);
  });

  it('keeps working with a custom store that has setAside but no dropAside', async () => {
    const memory = new InMemoryScopedPersistenceRegistryStore(DAMAGED);
    const registry: ScopedPersistenceRegistryStore = {
      read: () => memory.read(),
      write: (serialized) => memory.write(serialized),
      withLock: (operation) => memory.withLock(operation),
      setAside: () => memory.setAside(),
    };
    const { options } = repairing();
    const app = device().start({
      ...options,
      registry,
      countUnsentChanges: () => Promise.resolve(0),
    });

    await app.selectSubject('profile-a');
    await expect(app.handleProfileErased('profile-b')).resolves.toBeUndefined();
    await expect(app.purgeSignedOutPartitions({ unusedForMs: 0 })).resolves.toEqual({
      deleted: [],
      kept: [],
    });
    expect(memory.aside).toBe(DAMAGED);
  });

  it('deletes the damaged copy when tab A erases while tab B holds the lock', async () => {
    const { stored, registry, start } = keyValueDevice();
    const tabA = start();
    await tabA.selectSubject('profile-a');
    expect(stored.has(`${KEY}.damaged`)).toBe(true);

    let releaseLock: () => void = () => undefined;
    const held = new Promise<void>((resolve) => {
      releaseLock = resolve;
    });
    let lockAcquired: () => void = () => undefined;
    const acquired = new Promise<void>((resolve) => {
      lockAcquired = resolve;
    });

    const tabB = registry.withLock(async () => {
      lockAcquired();
      await held;
    });
    await acquired;

    const erasing = tabA.handleProfileErased('profile-b');
    await Promise.resolve();
    expect(stored.has(`${KEY}.damaged`)).toBe(true);

    releaseLock();
    await Promise.all([tabB, erasing]);
    expect(stored.has(`${KEY}.damaged`)).toBe(false);
  });
});
