import { describe, expect, it, vi } from 'vitest';

import {
  InMemoryScopedPersistenceRegistryStore,
  listScopedPersistenceRegistryEntries,
  recordScopedPersistenceErasure,
  ScopedPersistenceLifecycle,
  type ErasedProfile,
  type ScopedPersistenceLifecycleOptions,
  type TokenAccount,
} from './index.js';

const NAMESPACE = 'example';
const ISSUER = 'https://issuer.example.test';
const DAY = 86_400;

function account(subject: string, tokenIssuedAt: number, more: Partial<TokenAccount> = {}) {
  const tokenId = `${subject}-${String(tokenIssuedAt)}`;
  return { issuer: ISSUER, subject, tokenIssuedAt, tokenId, ...more };
}

type Options = Partial<ScopedPersistenceLifecycleOptions<{ close(): Promise<void> }>>;

/** The storage of one device. Every `start` is a new process or a new tab on it. */
function device() {
  const partitions = new Map<string, string>();
  const registry = new InMemoryScopedPersistenceRegistryStore();
  const start = (options: Options = {}) =>
    new ScopedPersistenceLifecycle({
      namespace: NAMESPACE,
      registry,
      open: ({ subject, storeName }) => {
        partitions.set(storeName, subject);
        return Promise.resolve({ close: () => Promise.resolve() });
      },
      erase: ({ storeName }) => {
        partitions.delete(storeName);
        return Promise.resolve();
      },
      resetUserScopedState: () => undefined,
      ...options,
    });
  const left = async () => {
    const entries = await listScopedPersistenceRegistryEntries({ namespace: NAMESPACE, registry });
    const subjects = [...partitions.values()].sort();
    expect(entries.map(({ subject }) => subject).sort()).toEqual(subjects);
    return subjects;
  };
  return { partitions, registry, start, left };
}

async function deviceWithTwoAccounts() {
  const disk = device();
  const app = disk.start();
  await app.selectSubject('profile-a', account('a', DAY));
  await app.selectSubject('profile-b', account('b', DAY));
  await app.clear();
  return disk;
}

describe('an account that was erased while the app was closed', () => {
  it('loses its partition on the first refused token, also when it was not used last', async () => {
    const { start, left } = await deviceWithTwoAccounts();

    await start().handleAccountErased({ account: account('a', DAY + 1) });

    expect(await left()).toEqual(['profile-b']);
  });

  it.each<[string, ErasedProfile, readonly string[]]>([
    ['the token that confirmed the profile', { account: account('a', DAY) }, ['profile-b']],
    ['another token of the same second', { account: account('a', DAY, { tokenId: 'x' }) }, []],
    [
      'another token of the same second for the known profile',
      { profileId: 'profile-a', account: account('a', DAY, { tokenId: 'x' }) },
      ['profile-b'],
    ],
    ['an older token', { account: account('a', DAY - 1) }, []],
    [
      'an older token for the known profile',
      { profileId: 'profile-a', account: account('a', DAY - 1) },
      [],
    ],
    [
      'a newer token for another profile of the account',
      { profileId: 'profile-old', account: account('a', DAY + 1) },
      [],
    ],
    [
      'the same subject at another issuer',
      { account: account('a', DAY + 1, { issuer: 'https://other.example.test' }) },
      [],
    ],
    ['an opaque token', {}, []],
    ['an opaque token for the known profile', { profileId: 'profile-a' }, []],
    ['an empty issuer', { account: account('a', DAY + 1, { issuer: ' ' }) }, []],
    ['no token time', { account: account('a', Number.NaN) }, []],
  ])('handles %s', async (_name, erased, remaining) => {
    const { start, left } = await deviceWithTwoAccounts();

    await start().handleAccountErased(erased);

    expect(await left()).toEqual(remaining.length === 0 ? ['profile-a', 'profile-b'] : remaining);
  });

  it('keeps a partition that a newer token confirmed in another tab', async () => {
    const { start, left } = await deviceWithTwoAccounts();
    const oldTab = start();
    await start().selectSubject('profile-a', account('a', 2 * DAY));

    await oldTab.handleAccountErased({ account: account('a', 2 * DAY - 1) });

    expect(await left()).toEqual(['profile-a', 'profile-b']);
  });

  it.each([
    ['another session', 'session-1', undefined, ['profile-a']],
    ['the same session', 'session-2', undefined, []],
    ['a session it does not name', undefined, undefined, []],
    ['another session for the known profile', 'session-1', 'profile-a', []],
  ])('handles a newer token of %s', async (_name, sessionId, profileId, remaining) => {
    const { start, left } = device();
    await start().selectSubject('profile-a', account('a', DAY, { sessionId: 'session-2' }));

    const refused = account('a', DAY + 1, { sessionId });
    await start().handleAccountErased({ profileId, account: refused });

    expect(await left()).toEqual(remaining);
  });

  it('keeps the newest confirmation when an older token answers later', async () => {
    const { start, left } = await deviceWithTwoAccounts();
    const app = start();
    await app.selectSubject('profile-a', account('a', 3 * DAY));
    await app.clear();
    await app.selectSubject('profile-a', account('a', 2 * DAY));
    await app.clear();

    await app.handleAccountErased({ account: account('a', 3 * DAY - 1) });

    expect(await left()).toEqual(['profile-a', 'profile-b']);
  });

  it('keeps a partition without a recorded owner', async () => {
    const { start, left } = device();
    await start().selectSubject('profile-a');

    await start().handleAccountErased({ account: account('a', DAY) });

    expect(await left()).toEqual(['profile-a']);
  });

  it('never opens the erased partition again in this process', async () => {
    const { start } = await deviceWithTwoAccounts();
    const app = start();
    await app.handleAccountErased({ account: account('a', DAY + 1) });

    await app.selectSubject('profile-a', account('a', DAY + 2));

    expect(app.state).toMatchObject({ reason: 'profile-erased', cleanup: 'complete' });
  });

  it('leaves the open partition of another account and of the erased one alone', async () => {
    const { start, left } = await deviceWithTwoAccounts();
    const close = vi.fn(() => Promise.resolve());
    const app = start({ open: () => Promise.resolve({ close }) });
    await app.selectSubject('profile-b', account('b', DAY));

    await app.handleAccountErased({ account: account('a', DAY + 1) });
    await app.handleAccountErased({ account: account('b', DAY + 1) });

    expect(app.state).toMatchObject({ status: 'ready', partition: { subject: 'profile-b' } });
    expect(close).not.toHaveBeenCalled();
    expect(await left()).toEqual(['profile-b']);
  });

  it('finishes the deletion on the next start when it failed', async () => {
    const { start, left } = await deviceWithTwoAccounts();
    const erase = vi.fn(() => Promise.reject(new Error('disk')));
    const failing = start({ erase });
    await expect(failing.handleAccountErased({ account: account('a', DAY + 1) })).rejects.toThrow(
      'disk',
    );
    expect(failing.state).toMatchObject({ reason: 'profile-erased', cleanup: 'failed' });
    expect(erase).toHaveBeenCalledOnce();
    expect(await left()).toEqual(['profile-a', 'profile-b']);

    const restarted = start();
    await restarted.clear();

    expect(await left()).toEqual(['profile-b']);
  });
});

describe('an account that is erased while its partition is still selected', () => {
  const erased = { profileId: 'profile-a', account: account('a', DAY) };

  it('loses its partition when the next account opens', async () => {
    const { start, left } = await deviceWithTwoAccounts();
    const app = start();
    await app.selectSubject('profile-a', account('a', DAY));

    await app.handleAccountErased(erased);
    expect(await left()).toEqual(['profile-a', 'profile-b']);
    await app.selectSubject('profile-b', account('b', DAY));

    expect(await left()).toEqual(['profile-b']);
    expect(app.current()?.subject).toBe('profile-b');
  });

  it('keeps it when a newer token confirmed the profile', async () => {
    const { start, left } = await deviceWithTwoAccounts();
    const app = start();
    await app.selectSubject('profile-a', account('a', DAY + 1));

    await app.handleAccountErased(erased);
    await app.clear();

    expect(await left()).toEqual(['profile-a', 'profile-b']);
  });

  it('keeps a new profile that the same token confirmed', async () => {
    const { start, left } = device();
    const app = start();
    await app.selectSubject('profile-new', account('a', DAY));

    await app.handleAccountErased({ account: account('a', DAY) });
    await app.handleAccountErased(erased);
    await app.clear();

    expect(await left()).toEqual(['profile-new']);
  });
});

describe('a failed erasure of an account', () => {
  it('is tried again when the registry could not name the account while another one is open', async () => {
    const { registry, start, left } = await deviceWithTwoAccounts();
    const app = start();
    await app.selectSubject('profile-b', account('b', DAY));
    const write = vi.spyOn(registry, 'write').mockRejectedValueOnce(new Error('full'));

    const erasure = app.handleAccountErased({ profileId: 'profile-a', account: account('a', DAY) });
    await expect(erasure).rejects.toThrow('full');
    write.mockRestore();
    expect(app.current()?.subject).toBe('profile-b');
    expect(await left()).toEqual(['profile-a', 'profile-b']);
    await app.clear();

    expect(await left()).toEqual(['profile-b']);
  });

  it('leaves the open profile of another account usable', async () => {
    const { start } = await deviceWithTwoAccounts();
    const app = start({ erase: () => Promise.reject(new Error('disk')) });
    await app.selectSubject('profile-b', account('b', DAY));

    const erasure = app.handleAccountErased({ account: account('a', DAY + 1) });

    await expect(erasure).rejects.toThrow('disk');
    expect(app.current()?.subject).toBe('profile-b');
  });

  it('is not reported as the failure of the next erased account', async () => {
    const disk = await deviceWithTwoAccounts();
    let isStuck = true;
    const erase = ({ storeName }: { readonly storeName: string }) => {
      if (isStuck && disk.partitions.get(storeName) === 'profile-a') {
        return Promise.reject(new Error('stuck partition'));
      }
      disk.partitions.delete(storeName);
      return Promise.resolve();
    };
    const app = disk.start({ erase });
    const notified = vi.fn();
    app.subscribe(notified);
    await expect(app.handleAccountErased({ account: account('a', DAY + 1) })).rejects.toThrow(
      'stuck partition',
    );
    await app.clear();
    notified.mockClear();

    await app.handleAccountErased({ account: account('b', DAY + 1) });

    expect(await disk.left()).toEqual(['profile-a']);
    expect(app.state).toEqual({ status: 'signed-out' });
    expect(app.failedErasures).toMatchObject([
      { subject: 'profile-a', error: { message: 'stuck partition' }, dataDeleted: false },
    ]);

    isStuck = false;
    await app.clear();
    expect(await disk.left()).toEqual([]);
    expect(app.failedErasures).toEqual([]);
    expect(notified).toHaveBeenCalled();
  });

  it('is told apart from data that is still there when only its registry entry is left', async () => {
    const { partitions, start } = await deviceWithTwoAccounts();
    const app = start({
      erasureMarker: {
        mark: () => Promise.resolve(),
        isMarked: () => Promise.resolve(false),
        clear: () => Promise.reject(new Error('read-only storage')),
      },
    });

    const erasure = app.handleAccountErased({ account: account('a', DAY + 1) });

    await expect(erasure).rejects.toThrow('read-only storage');
    expect([...partitions.values()]).toEqual(['profile-b']);
    expect(app.failedErasures).toMatchObject([{ subject: 'profile-a', dataDeleted: true }]);
  });

  it('is reported when the registry cannot be read', async () => {
    const { start } = await deviceWithTwoAccounts();
    const registry = {
      read: () => Promise.reject(new Error('unreadable')),
      write: () => Promise.resolve(),
    };
    const app = start({ registry });

    const erasure = app.handleAccountErased({ account: account('a', DAY + 1) });

    await expect(erasure).rejects.toThrow('unreadable');
    expect(app.state).toMatchObject({ reason: 'profile-erased', cleanup: 'failed' });
  });
});

describe('a device that computes no digest', () => {
  const digests: Record<string, (value: string) => Promise<string>> = {
    'a rejected digest': () => Promise.reject(new Error('no crypto')),
    'a digest that throws': () => {
      throw new Error('no crypto');
    },
    'a digest that is no SHA-256': () => Promise.resolve('short'),
  };

  it.each(Object.entries(digests))('opens the partition with %s', async (_name, digest) => {
    const { start, left } = device();
    const known = await start().selectSubject('profile-a', account('a', DAY));
    const app = start({
      digest,
      resolveStore: () => ({ storeName: known?.storeName ?? '' }),
    });

    await app.selectSubject('profile-a', account('a', DAY + 1));
    expect(app.state.status).toBe('ready');
    await app.clear();
    await app.handleAccountErased({ account: account('a', DAY + 1) });

    expect(await left()).toEqual(['profile-a']);
  });
});

describe('the registry document', () => {
  it('stores a short owner without the issuer or the subject', async () => {
    const { registry, start } = device();
    await start().selectSubject('profile-a', account('secret-subject', DAY, { tokenId: 'token' }));

    const serialized = (await registry.read()) ?? '';

    expect(serialized).not.toMatch(/secret-subject|issuer\.example/u);
    const owner = /"owner":\{"id":"[0-9a-f]{32}","tokenIssuedAt":86400,"tokenId":"token"\}/u;
    expect(serialized).toMatch(owner);
  });

  it('keeps every entry, owner and erasure when tabs write at the same time', async () => {
    const { registry, start } = device();
    const tabs = ['a', 'b', 'c', 'd'].map((name) => ({ name, app: start() }));
    const wasSelected = tabs.map(({ name, app }) =>
      app.selectSubject(`profile-${name}`, account(name, DAY)),
    );
    await Promise.all(wasSelected);
    await Promise.all([
      recordScopedPersistenceErasure({ namespace: NAMESPACE, registry, subject: 'profile-a' }),
      ...tabs.slice(1).map(({ app }) => app.clear()),
    ]);

    const entries = await listScopedPersistenceRegistryEntries({ namespace: NAMESPACE, registry });
    const erasing = entries.filter((entry) => entry.erasing === true);
    expect(erasing.map(({ subject }) => subject)).toEqual(['profile-a']);
    expect((await registry.read())?.match(/"owner"/gu)).toHaveLength(4);
  });

  it('keeps fields of another version and opens a partition with an unreadable owner', async () => {
    const { registry, start } = device();
    await start().selectSubject('profile-a');
    const other = '"profile-a","owner":"other","later":{"kept":true}';
    await registry.write(((await registry.read()) ?? '').replace('"profile-a"', other));
    const app = start();

    await app.selectSubject('profile-a');
    await app.handleAccountErased({ account: account('b', DAY) });

    expect(app.state.status).toBe('ready');
    expect(await registry.read()).toContain('"owner":"other","later":{"kept":true}');
  });

  it('writes nothing while the same profile stays open', async () => {
    const { registry, start } = device();
    const app = start();
    await app.selectSubject('profile-a', account('a', DAY));
    const before = await registry.read();

    await app.selectSubject('profile-a', account('a', DAY + 1));

    expect(await registry.read()).toBe(before);
  });
});
