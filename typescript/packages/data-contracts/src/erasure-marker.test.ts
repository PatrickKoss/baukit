import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
  AmbiguousProductProfileErasureError,
  eraseProductProfile,
  type ErasureReceipt,
} from './erasure.js';
import { InMemoryProfileErasureMarkers, type ProfileErasureMarkerStore } from './erasure-marker.js';
import { InMemoryScopedPersistenceRegistryStore } from './identity.js';
import { ScopedPersistenceLifecycle } from './scoped-lifecycle.js';

/** `marked` holds the stored stage of each subject. */
class MemoryMarkers extends InMemoryProfileErasureMarkers {
  public constructor(public readonly marked = new Map<string, string>()) {
    super(marked);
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

function deleteAccount(
  store: ProfileErasureMarkerStore,
  eraseServerProfile: () => Promise<ErasureReceipt>,
) {
  return eraseProductProfile({
    erasureMarker: { subject: 'account-a', store },
    eraseServerProfile,
    eraseLocalPartition: () => Promise.resolve(),
    signOut: () => Promise.resolve(),
  });
}

describe('durable erasure marker', () => {
  it('stays marked when the process dies between server and local erase', async () => {
    const markers = new MemoryMarkers();
    const crash = new Error('crash');
    const result = await eraseProductProfile({
      erasureMarker: { subject: 'account-a', store: markers },
      eraseServerProfile: () => {
        expect(markers.marked.get('account-a')).toBe('asked');
        return Promise.resolve({ operationId: 'op', status: 'completed' });
      },
      eraseLocalPartition: () => Promise.reject(crash),
      signOut: () => Promise.resolve(),
    });
    expect(result.status).toBe('local-failure');
    expect(markers.marked.get('account-a')).toBe('confirmed');
  });

  it('clears the marker after a successful local delete or a refusal of the server', async () => {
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

  it.each([
    ['the answer is lost', new AmbiguousProductProfileErasureError(new Error('timeout'))],
    ['only the identity is left', { code: 'erasure_operation_failed' }],
  ])('keeps the question open when %s', async (_name, failure) => {
    const markers = new MemoryMarkers();

    await deleteAccount(markers, () => Promise.reject(failure as Error));

    await expect(markers.stageOf('account-a')).resolves.toBe('asked');
  });

  it('keeps the question of an earlier request open when the server refuses the next one', async () => {
    const markers = new MemoryMarkers();
    await markers.mark('account-a', 'asked');

    await deleteAccount(markers, () => Promise.reject(new Error('refused')));

    await expect(markers.stageOf('account-a')).resolves.toBe('asked');
  });

  it('keeps the receipt of another tab when this one is refused', async () => {
    const markers = new MemoryMarkers();

    await deleteAccount(markers, async () => {
      await markers.mark('account-a', 'confirmed');
      throw new Error('refused');
    });

    await expect(markers.stageOf('account-a')).resolves.toBe('confirmed');
  });

  it('deletes the local data also when the receipt cannot be stored', async () => {
    const markers = new MemoryMarkers();
    const eraseLocalPartition = vi.fn(() => Promise.resolve());
    const result = await eraseProductProfile({
      erasureMarker: { subject: 'account-a', store: markers },
      eraseServerProfile: () => {
        vi.spyOn(markers, 'mark').mockRejectedValue(new Error('full'));
        return Promise.resolve({ operationId: 'op', status: 'completed' });
      },
      eraseLocalPartition,
      signOut: () => Promise.resolve(),
    });

    expect(result).toMatchObject({ status: 'erased', warnings: [{ stage: 'local' }] });
    expect(eraseLocalPartition).toHaveBeenCalledOnce();
  });

  it('finishes the local delete on startup instead of reopening the partition', async () => {
    const markers = new MemoryMarkers();
    await markers.mark('account-a', 'confirmed');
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

  it.each(broken)('opens no partition when it %s, and the next try can', async (_name, stageOf) => {
    const { lifecycle, open, markers } = await usedDevice();
    const read = vi.spyOn(markers, 'stageOf').mockImplementation(stageOf);

    const failed = expect(lifecycle.selectSubject('account-a')).rejects.toThrow();
    await vi.advanceTimersByTimeAsync(TIME_LIMIT_MS);
    await failed;
    expect(open).not.toHaveBeenCalled();

    read.mockRestore();
    await expect(lifecycle.selectSubject('account-a')).resolves.toMatchObject({
      subject: 'account-a',
    });
  });

  it.each(broken)(
    'still deletes a signed-out partition when it %s on reading',
    async (_name, stageOf) => {
      const { lifecycle, erase, markers } = await usedDevice();
      vi.spyOn(markers, 'stageOf').mockImplementation(stageOf);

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
    vi.spyOn(markers, 'stageOf').mockImplementation(never);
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
    const read = vi.spyOn(markers, 'stageOf').mockRejectedValue(new Error('unreadable'));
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
    const read = vi.spyOn(markers, 'stageOf').mockRejectedValue(new Error('unreadable'));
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
