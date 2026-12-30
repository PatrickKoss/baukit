import { describe, expect, it, vi } from 'vitest';

import { listScopedPersistenceRegistryEntries, StorageError } from './index.js';
import {
  account,
  DAY,
  deviceWithTwoAccounts,
  NAMESPACE,
} from './test-support/accounts-on-device.js';

const DAMAGE = new Error('malformed file');

/** `profile-a` signed in on a device where its store does not open until something deletes it. */
async function deviceWithDamagedStore(failure: unknown = DAMAGE) {
  const { registry, start, left, partitions } = await deviceWithTwoAccounts();
  const damaged = [...partitions].find(([, subject]) => subject === 'profile-a')?.[0];
  const deleted: string[] = [];
  const deleteDamagedStore = vi.fn(({ storeName }: { readonly storeName: string }) => {
    deleted.push(storeName);
    return Promise.resolve();
  });
  const erase = vi.fn(() => Promise.resolve());
  const open = vi.fn(({ storeName }: { readonly storeName: string }) => {
    if (storeName !== damaged || deleted.includes(storeName)) {
      return Promise.resolve({ close: () => Promise.resolve() });
    }
    return Promise.reject(failure instanceof Error ? failure : new Error(String(failure)));
  });
  const app = start({ open, erase, deleteDamagedStore });
  await expect(app.selectSubject('profile-a', account('a', DAY))).rejects.toThrow();
  const entry = async () =>
    (await listScopedPersistenceRegistryEntries({ namespace: NAMESPACE, registry })).find(
      ({ subject }) => subject === 'profile-a',
    );
  return { app, damaged, deleted, deleteDamagedStore, entry, erase, left, open, start };
}

describe('replacing a damaged store', () => {
  it('opens an empty store and keeps the registry entry', async () => {
    const { app, damaged, deleted, entry, erase, start } = await deviceWithDamagedStore();
    const before = await entry();

    await expect(app.replaceDamaged('profile-a')).resolves.toMatchObject({
      status: 'replaced',
      partition: { subject: 'profile-a', storeName: damaged },
    });

    expect(app.state.status).toBe('ready');
    expect(deleted).toEqual([damaged]);
    expect(erase).not.toHaveBeenCalled();
    await expect(entry()).resolves.toMatchObject({ storeName: before?.storeName });
    await app.clear();
    await expect(start().handleAccountErased({ account: account('a', DAY + 1) })).resolves.toBe(
      'erased',
    );
  });

  it.each([
    ['another account', 'profile-b'],
    ['an account without a partition', 'profile-c'],
  ])('deletes nothing for %s', async (_name, subject) => {
    const { app, deleted } = await deviceWithDamagedStore();
    const { state } = app;

    await expect(app.replaceDamaged(subject)).resolves.toEqual({ status: 'not-damaged' });

    expect(deleted).toEqual([]);
    expect(app.state).toBe(state);
  });

  it.each([
    ['the full disk', new StorageError('storage_quota_exceeded', 'full')],
    [
      'an error around the full disk',
      new Error('open failed', { cause: new DOMException('full', 'QuotaExceededError') }),
    ],
    [
      'an error around the storage error',
      new Error('open failed', { cause: new StorageError('storage_quota_exceeded', 'full') }),
    ],
    ['a closed store', new StorageError('storage_closed', 'closed')],
  ])('deletes nothing after %s', async (_name, failure) => {
    const { app, deleted } = await deviceWithDamagedStore(failure);

    await expect(app.replaceDamaged('profile-a')).resolves.toEqual({ status: 'not-damaged' });

    expect(deleted).toEqual([]);
    expect(app.state).toMatchObject({ reason: 'initialization-failed' });
  });

  it('deletes nothing when the block has another cause than the store', async () => {
    const { registry, start } = await deviceWithTwoAccounts();
    const deleteDamagedStore = vi.fn(() => Promise.resolve());
    const app = start({ deleteDamagedStore });
    const read = vi.spyOn(registry, 'read').mockRejectedValue(new Error('busy'));
    await expect(app.selectSubject('profile-a')).rejects.toThrow('busy');
    read.mockRestore();

    await expect(app.replaceDamaged('profile-a')).resolves.toEqual({ status: 'not-damaged' });

    expect(deleteDamagedStore).not.toHaveBeenCalled();
  });

  it('deletes nothing when a retry before it opened the store', async () => {
    const { app, open, deleted } = await deviceWithDamagedStore();
    open.mockResolvedValue({ close: () => Promise.resolve() });

    const retried = app.selectSubject('profile-a');
    const replaced = app.replaceDamaged('profile-a');

    await expect(retried).resolves.toMatchObject({ subject: 'profile-a' });
    await expect(replaced).resolves.toEqual({ status: 'not-damaged' });
    expect(deleted).toEqual([]);
  });

  it.each([
    ['signed out', (app: { clear(): Promise<void> }) => app.clear()],
    [
      'chose another account',
      (app: { selectSubject(subject: string): Promise<unknown> }) => app.selectSubject('profile-b'),
    ],
  ])('deletes nothing after the person %s', async (_name, leave) => {
    const { app, deleted } = await deviceWithDamagedStore();
    const left = leave(app);

    await expect(app.replaceDamaged('profile-a')).resolves.toEqual({ status: 'not-damaged' });

    await left;
    expect(deleted).toEqual([]);
  });

  it('runs once for two presses', async () => {
    const { app, deleted } = await deviceWithDamagedStore();

    const results = await Promise.all([
      app.replaceDamaged('profile-a'),
      app.replaceDamaged('profile-a'),
    ]);

    expect(results.map(({ status }) => status)).toEqual(['replaced', 'not-damaged']);
    expect(deleted).toHaveLength(1);
  });

  it('reports a failed deletion, stays blocked and can be asked again', async () => {
    const { app, deleteDamagedStore, open } = await deviceWithDamagedStore();
    const { state } = app;
    const failure = new Error('busy');
    deleteDamagedStore.mockRejectedValueOnce(failure);
    open.mockClear();

    await expect(app.replaceDamaged('profile-a')).resolves.toEqual({
      status: 'delete-failed',
      error: failure,
    });

    expect(open).not.toHaveBeenCalled();
    expect(app.state).toEqual(state);
    await expect(app.replaceDamaged('profile-a')).resolves.toMatchObject({ status: 'replaced' });
  });

  it('reports an opening that fails after the deletion', async () => {
    const { app, open } = await deviceWithDamagedStore();
    const failure = new Error('no permission');
    open.mockRejectedValueOnce(failure);

    await expect(app.replaceDamaged('profile-a')).resolves.toEqual({
      status: 'open-failed',
      error: failure,
    });

    expect(app.state).toMatchObject({ reason: 'initialization-failed', error: failure });
  });

  it('leaves the next account open when the person switches during the deletion', async () => {
    const { app, deleteDamagedStore } = await deviceWithDamagedStore();
    let next: Promise<unknown> | undefined;
    deleteDamagedStore.mockImplementationOnce(() => {
      next = app.selectSubject('profile-b');
      return Promise.resolve();
    });

    await expect(app.replaceDamaged('profile-a')).resolves.toEqual({
      status: 'replaced',
      partition: undefined,
    });

    await next;
    expect(app.current()?.subject).toBe('profile-b');
  });

  it('needs the hook that deletes only the store', async () => {
    const { start } = await deviceWithTwoAccounts();

    await expect(start().replaceDamaged('profile-a')).rejects.toThrow('deleteDamagedStore');
  });
});
