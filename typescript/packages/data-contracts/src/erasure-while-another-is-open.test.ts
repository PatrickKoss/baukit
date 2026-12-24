import { describe, expect, it, vi } from 'vitest';

import { eraseProductProfile } from './erasure.js';
import type { ProfileErasureMarkerStore } from './erasure.js';
import type { ScopedPersistenceLifecycle } from './scoped-lifecycle.js';
import { account, DAY, device, deviceWithTwoAccounts } from './test-support/accounts-on-device.js';

type App = ScopedPersistenceLifecycle<{ close(): Promise<void> }>;

function snapshot(app: App) {
  return { state: app.state, partition: app.current(), revision: app.transitionRevision };
}

describe('a profile erased while another one is selected', () => {
  it('loses its data and leaves the open partition alone', async () => {
    const { start, left } = await deviceWithTwoAccounts();
    const close = vi.fn(() => Promise.resolve());
    const resetUserScopedState = vi.fn();
    const app = start({ open: () => Promise.resolve({ close }), resetUserScopedState });
    await app.selectSubject('profile-b');
    resetUserScopedState.mockClear();
    const before = snapshot(app);

    await app.handleProfileErased('profile-a');

    expect(await left()).toEqual(['profile-b']);
    expect(snapshot(app)).toEqual(before);
    expect(app.current()).toBe(before.partition);
    expect(close).not.toHaveBeenCalled();
    expect(resetUserScopedState).not.toHaveBeenCalled();
  });

  it('loses its data while the other one opens', async () => {
    const { start, left } = await deviceWithTwoAccounts();
    const app = start();
    const opening = app.selectSubject('profile-b');

    await app.handleProfileErased('profile-a');

    await expect(opening).resolves.toMatchObject({ subject: 'profile-b' });
    expect(app.current()?.subject).toBe('profile-b');
    expect(await left()).toEqual(['profile-b']);
  });

  it.each([
    ['another recorded account', account('c', DAY)],
    ['a newer token', account('a', DAY + 1)],
  ])('loses its data also when the device recorded %s', async (_name, recorded) => {
    const { start, left } = device();
    const app = start();
    await app.selectSubject('profile-a', recorded);
    await app.selectSubject('profile-b', account('b', DAY));

    await app.handleProfileErased('profile-a');

    expect(await left()).toEqual(['profile-b']);
  });

  it('resolves when this device never had it', async () => {
    const { start, left } = device();
    const erase = vi.fn(() => Promise.resolve());
    const app = start({ erase });
    await app.selectSubject('profile-b');

    await app.handleProfileErased('profile-a');

    expect(erase).not.toHaveBeenCalled();
    expect(await left()).toEqual(['profile-b']);
  });

  it.each(['before the call', 'after the call'])(
    'is reported when its deletion fails, and the next transition finishes it (replaced %s)',
    async (replaced) => {
      const { partitions, start, left } = await deviceWithTwoAccounts();
      const busy = new Error('busy');
      const erase = vi.fn(({ storeName }: { storeName: string }) =>
        Promise.resolve(void partitions.delete(storeName)),
      );
      const app = start({ erase });
      await app.selectSubject('profile-a');
      if (replaced === 'before the call') await app.selectSubject('profile-b');
      const reported: unknown[] = [];
      app.subscribe(() => reported.push(...app.failedErasures));
      erase.mockRejectedValueOnce(busy);

      const failed = expect(app.handleProfileErased('profile-a')).rejects.toBe(busy);
      await app.selectSubject('profile-b');
      await failed;

      expect(reported).toContainEqual({ subject: 'profile-a', error: busy, dataDeleted: false });
      expect(app.state).toMatchObject({
        status: 'ready',
        partition: { subject: 'profile-b' },
      });
      await app.clear();
      expect(app.failedErasures).toEqual([]);
      expect(await left()).toEqual(['profile-b']);
    },
  );

  it('is reported when the registry cannot be read, and the next transition finishes it', async () => {
    const { registry, partitions, start, left } = await deviceWithTwoAccounts();
    const app = start();
    await app.selectSubject('profile-b');
    const read = vi.spyOn(registry, 'read').mockRejectedValue(new Error('unreadable'));

    await expect(app.handleProfileErased('profile-a')).rejects.toThrow('unreadable');

    read.mockRestore();
    expect([...partitions.values()]).toEqual(['profile-b']);
    expect(app.failedErasures).toMatchObject([{ subject: 'profile-a', dataDeleted: true }]);
    expect(app.current()?.subject).toBe('profile-b');
    await app.clear();
    expect(app.failedErasures).toEqual([]);
    expect(await left()).toEqual(['profile-b']);
  });

  it('keeps the marker of an account deletion until its data is gone', async () => {
    const { partitions, start, left } = await deviceWithTwoAccounts();
    const marked = new Set<string>();
    const store: ProfileErasureMarkerStore = {
      mark: (subject) => Promise.resolve(void marked.add(subject)),
      isMarked: (subject) => Promise.resolve(marked.has(subject)),
      clear: (subject) => {
        expect([...partitions.values()]).not.toContain(subject);
        return Promise.resolve(void marked.delete(subject));
      },
    };
    let isBusy = true;
    const app = start({
      erasureMarker: store,
      erase: ({ storeName }) =>
        isBusy
          ? Promise.reject(new Error('busy'))
          : Promise.resolve(void partitions.delete(storeName)),
    });
    await app.selectSubject('profile-b');
    const deleteProfileA = () =>
      eraseProductProfile({
        erasureMarker: { subject: 'profile-a', store },
        eraseServerProfile: () => Promise.resolve({ operationId: 'op', status: 'completed' }),
        eraseLocalPartition: () => app.handleProfileErased('profile-a'),
        signOut: () => Promise.resolve(),
      });

    await expect(deleteProfileA()).resolves.toMatchObject({ status: 'local-failure' });
    expect([...marked]).toEqual(['profile-a']);
    isBusy = false;

    await expect(deleteProfileA()).resolves.toMatchObject({ status: 'erased' });
    expect([...marked]).toEqual([]);
    expect(await left()).toEqual(['profile-b']);
  });
});
