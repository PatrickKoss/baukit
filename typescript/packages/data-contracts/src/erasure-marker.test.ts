import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { eraseProductProfile, type ProfileErasureMarkerStore } from './erasure.js';
import { InMemoryScopedPersistenceRegistryStore } from './identity.js';
import { ScopedPersistenceLifecycle } from './scoped-lifecycle.js';

class MemoryMarkers implements ProfileErasureMarkerStore {
  public readonly marked = new Set<string>();
  public mark(subject: string): Promise<void> {
    this.marked.add(subject);
    return Promise.resolve();
  }
  public isMarked(subject: string): Promise<boolean> {
    return Promise.resolve(this.marked.has(subject));
  }
  public clear(subject: string): Promise<void> {
    this.marked.delete(subject);
    return Promise.resolve();
  }
}

const digest = (value: string): Promise<string> =>
  Promise.resolve(value.endsWith(':account-a') ? 'a'.repeat(64) : 'b'.repeat(64));

function lifecycleWith(store: ProfileErasureMarkerStore) {
  const open = vi.fn(() => Promise.resolve({ close: () => Promise.resolve() }));
  const erase = vi.fn(() => Promise.resolve());
  const lifecycle = new ScopedPersistenceLifecycle({
    namespace: 'example',
    registry: new InMemoryScopedPersistenceRegistryStore(),
    digest,
    open,
    erase,
    erasureMarker: store,
    resetUserScopedState: () => undefined,
  });
  return { lifecycle, open, erase };
}

describe('durable erasure marker', () => {
  it('stays marked when the process dies between server and local erase', async () => {
    const markers = new MemoryMarkers();
    const crash = new Error('crash');
    const result = await eraseProductProfile({
      erasureMarker: { subject: 'account-a', store: markers },
      eraseServerProfile: () => {
        expect(markers.marked.has('account-a')).toBe(true);
        return Promise.resolve({ operationId: 'op', status: 'completed' });
      },
      eraseLocalPartition: () => Promise.reject(crash),
      signOut: () => Promise.resolve(),
    });
    expect(result.status).toBe('local-failure');
    expect(markers.marked.has('account-a')).toBe(true);
  });

  it('clears the marker after a successful local delete or a server failure', async () => {
    const markers = new MemoryMarkers();
    const base = {
      erasureMarker: { subject: 'account-a', store: markers },
      eraseLocalPartition: () => Promise.resolve(),
      signOut: () => Promise.resolve(),
    };
    await eraseProductProfile({
      ...base,
      eraseServerProfile: () => Promise.resolve({ operationId: 'op', status: 'completed' }),
    });
    expect(markers.marked.size).toBe(0);
    await eraseProductProfile({ ...base, eraseServerProfile: () => Promise.reject(new Error()) });
    expect(markers.marked.size).toBe(0);
  });

  it('finishes the local delete on startup instead of reopening the partition', async () => {
    const markers = new MemoryMarkers();
    await markers.mark('account-a');
    const { lifecycle, open, erase } = lifecycleWith(markers);

    await expect(lifecycle.selectSubject('account-a')).resolves.toBeUndefined();

    expect(open).not.toHaveBeenCalled();
    expect(erase).toHaveBeenCalledOnce();
    expect(markers.marked.size).toBe(0);
    expect(lifecycle.state).toMatchObject({ status: 'blocked', reason: 'profile-erased' });
    await expect(lifecycle.selectSubject('account-b')).resolves.toMatchObject({
      subject: 'account-b',
    });
  });
});

describe('an erasure marker store that does not answer', () => {
  const TIME_LIMIT_MS = 5000;
  const never = () => new Promise<never>(() => undefined);
  const broken = [
    ['never answers', never],
    ['rejects', () => Promise.reject(new Error('unreadable'))],
  ] as const;

  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  /** Two accounts used this device, and the next app start opens one of them. */
  async function usedDevice() {
    const markers = new MemoryMarkers();
    const used = lifecycleWith(markers);
    await used.lifecycle.selectSubject('account-a');
    await used.lifecycle.selectSubject('account-b');
    used.open.mockClear();
    return { ...used, markers };
  }

  it.each(broken)(
    'opens no partition when it %s, and the next try can',
    async (_name, isMarked) => {
      const { lifecycle, open, markers } = await usedDevice();
      const read = vi.spyOn(markers, 'isMarked').mockImplementation(isMarked);

      const failed = expect(lifecycle.selectSubject('account-a')).rejects.toThrow();
      await vi.advanceTimersByTimeAsync(TIME_LIMIT_MS);
      await failed;
      expect(open).not.toHaveBeenCalled();

      read.mockRestore();
      await expect(lifecycle.selectSubject('account-a')).resolves.toMatchObject({
        subject: 'account-a',
      });
    },
  );

  it.each(broken)(
    'still deletes a signed-out partition when it %s on reading',
    async (_name, isMarked) => {
      const { lifecycle, erase, markers } = await usedDevice();
      vi.spyOn(markers, 'isMarked').mockImplementation(isMarked);

      const deleted = lifecycle.deleteSignedOutPartition('account-a', {
        discardUnsentChanges: true,
      });
      await vi.advanceTimersByTimeAsync(TIME_LIMIT_MS);

      await expect(deleted).resolves.toEqual({ status: 'deleted' });
      expect(erase).toHaveBeenCalledOnce();
    },
  );

  it('reports a marker that it never clears, and keeps the queue going', async () => {
    const { lifecycle, erase, markers } = await usedDevice();
    vi.spyOn(markers, 'clear').mockImplementation(never);

    const deleted = lifecycle.deleteSignedOutPartition('account-a', { discardUnsentChanges: true });
    const next = lifecycle.selectSubject('account-b');
    await vi.advanceTimersByTimeAsync(TIME_LIMIT_MS);

    await expect(deleted).resolves.toEqual({
      status: 'deleted',
      entryError: expect.any(Error) as Error,
    });
    expect(erase).toHaveBeenCalledOnce();
    await expect(next).resolves.toMatchObject({ subject: 'account-b' });
  });

  it('erases the open profile and keeps it closed until the marker can be read', async () => {
    const { lifecycle, erase, open, markers } = await usedDevice();
    vi.spyOn(markers, 'isMarked').mockImplementation(never);
    erase.mockRejectedValue(new Error('busy'));

    const failed = expect(lifecycle.handleProfileErased('account-b')).rejects.toThrow('busy');
    await vi.advanceTimersByTimeAsync(TIME_LIMIT_MS);
    await failed;
    expect(erase).toHaveBeenCalledOnce();

    const reopened = lifecycle.selectSubject('account-b');
    await vi.advanceTimersByTimeAsync(TIME_LIMIT_MS);
    await expect(reopened).resolves.toBeUndefined();
    expect(lifecycle.state).toMatchObject({ reason: 'profile-erased', cleanup: 'failed' });
    expect(open).not.toHaveBeenCalled();
  });

  it('tries a failed erasure again with the next account when the marker could not be read', async () => {
    const { lifecycle, erase, markers } = await usedDevice();
    const read = vi.spyOn(markers, 'isMarked').mockRejectedValue(new Error('unreadable'));
    erase.mockRejectedValueOnce(new Error('busy'));
    await expect(lifecycle.handleProfileErased('account-b')).rejects.toThrow('busy');
    read.mockRestore();

    await lifecycle.selectSubject('account-a');

    expect(erase.mock.calls).toEqual([
      [expect.objectContaining({ subject: 'account-b' })],
      [expect.objectContaining({ subject: 'account-b' })],
    ]);
  });

  it('does not delete a kept partition again when the marker could not be read', async () => {
    const { lifecycle, erase, markers } = await usedDevice();
    const read = vi.spyOn(markers, 'isMarked').mockRejectedValue(new Error('unreadable'));
    erase.mockRejectedValueOnce(new Error('busy'));
    await expect(
      lifecycle.deleteSignedOutPartition('account-a', { discardUnsentChanges: true }),
    ).rejects.toThrow('busy');
    read.mockRestore();

    await expect(lifecycle.selectSubject('account-a')).resolves.toMatchObject({
      subject: 'account-a',
    });
    expect(erase).toHaveBeenCalledOnce();
  });

  it('signs out after an account deletion although it never clears the marker', async () => {
    const markers = new MemoryMarkers();
    vi.spyOn(markers, 'clear').mockImplementation(never);
    const signOut = vi.fn(() => Promise.resolve());

    const result = eraseProductProfile({
      erasureMarker: { subject: 'account-a', store: markers },
      eraseServerProfile: () => Promise.resolve({ operationId: 'op', status: 'completed' }),
      eraseLocalPartition: () => Promise.resolve(),
      signOut,
    });
    await vi.advanceTimersByTimeAsync(TIME_LIMIT_MS);

    await expect(result).resolves.toMatchObject({
      status: 'erased',
      warnings: [{ stage: 'local' }],
    });
    expect(signOut).toHaveBeenCalledOnce();
  });
});
