import { describe, expect, it, vi } from 'vitest';

import { eraseProductProfile } from './erasure.js';
import { InMemoryProfileErasureMarkers, type ProfileErasureMarkerStore } from './erasure-marker.js';
import {
  InMemoryScopedPersistenceRegistryStore,
  listScopedPersistenceRegistryEntries,
  type ScopedPersistenceRegistryStore,
} from './identity.js';
import type {
  ClosableScopedPersistence,
  ScopedPersistenceLifecycleOptions,
} from './scoped-lifecycle-contracts.js';
import { ScopedPersistenceLifecycle } from './scoped-lifecycle.js';

const NAMESPACE = 'example';
const REGISTRY_LIMIT_MS = 5000;
const STORAGE_FAILURE = 'storage failure';
const NO_MARKERS: ProfileErasureMarkerStore = {
  mark: () => Promise.resolve(),
  stageOf: () => Promise.resolve(undefined),
  clear: () => Promise.resolve(),
};

/** What stays on the device when the app stops. `storageCalls` counts every write and delete. */
class Device {
  public readonly partitions = new Map<string, string>();
  public readonly marks = new Map<string, string>();
  public readonly markers = new InMemoryProfileErasureMarkers(this.marks);
  public readonly registry = new InMemoryScopedPersistenceRegistryStore();
  public stopped = false;
  private storageCalls = 0;
  private failingFrom = Infinity;

  public stopAfter(calls: number): void {
    this.failingFrom = this.storageCalls + calls;
  }

  public restart(): void {
    this.failingFrom = Infinity;
  }

  public change(apply: () => Promise<void> | void): Promise<void> {
    if (this.storageCalls >= this.failingFrom) {
      this.stopped = true;
      return Promise.reject(new Error(STORAGE_FAILURE));
    }
    this.storageCalls += 1;
    return Promise.resolve(apply());
  }

  public async registered(): Promise<readonly string[]> {
    const { registry } = this;
    const entries = await listScopedPersistenceRegistryEntries({ namespace: NAMESPACE, registry });
    return entries.map(({ subject }) => subject);
  }
}

function markersOf(device: Device): ProfileErasureMarkerStore {
  return {
    mark: (subject, stage) => device.change(() => device.markers.mark(subject, stage)),
    stageOf: (subject) => device.markers.stageOf(subject),
    clear: (subject) => device.change(() => device.markers.clear(subject)),
  };
}

type Options = Partial<ScopedPersistenceLifecycleOptions<ClosableScopedPersistence>>;

function startApp(device: Device, options: Options = {}) {
  const registry: ScopedPersistenceRegistryStore = {
    read: () => device.registry.read(),
    write: (serialized) => device.change(() => device.registry.write(serialized)),
    withLock: (operation) => operation(),
  };
  return new ScopedPersistenceLifecycle({
    namespace: NAMESPACE,
    registry,
    digest: (value) => Promise.resolve((value.endsWith('account-a') ? 'a' : 'b').repeat(64)),
    erasureMarker: markersOf(device),
    countUnsentChanges: () => Promise.resolve(1),
    open: ({ subject, storeName }) => {
      if (!device.partitions.has(storeName)) device.partitions.set(storeName, subject);
      return Promise.resolve({ close: () => Promise.resolve() });
    },
    erase: ({ storeName }) => device.change(() => void device.partitions.delete(storeName)),
    resetUserScopedState: () => undefined,
    ...options,
  });
}

async function deviceWithTwoAccounts() {
  const device = new Device();
  const app = startApp(device);
  await app.selectSubject('account-b');
  await app.selectSubject('account-a');
  return { device, app };
}

function deleteAccountA(device: Device, app: ReturnType<typeof startApp>) {
  return eraseProductProfile({
    erasureMarker: { subject: 'account-a', store: markersOf(device) },
    eraseServerProfile: () => Promise.resolve({ operationId: 'op', status: 'completed' }),
    eraseLocalPartition: async () => {
      await app.eraseActivePartition();
    },
    signOut: () => Promise.resolve(),
  });
}

/** The app stops after it wrote the mark and before the request leaves the device. */
async function stopBeforeRequest(device: Device, app: ReturnType<typeof startApp>): Promise<void> {
  await new Promise<void>((resolve) => {
    void eraseProductProfile({
      erasureMarker: { subject: 'account-a', store: markersOf(device) },
      eraseServerProfile: () => {
        resolve();
        return new Promise(() => undefined);
      },
      eraseLocalPartition: () => app.handleProfileErased('account-a'),
      signOut: () => Promise.resolve(),
    });
  });
}

async function expectOnlyAccountBLeft(device: Device): Promise<void> {
  expect([...device.partitions.values()]).toEqual(['account-b']);
  expect([...device.marks]).toEqual([]);
  expect(await device.registered()).toEqual(['account-b']);
}

const nextStarts = {
  'nobody signs in': (app: ReturnType<typeof startApp>) => app.clear(),
  'another account signs in': async (app: ReturnType<typeof startApp>) => {
    await app.clear();
    await app.selectSubject('account-b');
    expect(app.state).toMatchObject({ status: 'ready', partition: { subject: 'account-b' } });
  },
  'the session is already expired': (app: ReturnType<typeof startApp>) =>
    app.handleSessionExpired('account-b'),
};

describe('an account deletion that stopped halfway', () => {
  it.each(Object.entries(nextStarts))(
    'is finished after a stop at any step when %s',
    async (_name, nextStart) => {
      let device: Device;
      let completedCalls = 1;
      do {
        const before = await deviceWithTwoAccounts();
        device = before.device;
        device.stopAfter(completedCalls);
        await deleteAccountA(device, before.app);
        device.restart();
        const isUnanswered = device.marks.get('account-a') === 'asked';

        const app = startApp(device);
        await nextStart(app);

        if (isUnanswered) {
          expect([...device.partitions.values()]).toContain('account-a');
          await app.handleProfileErased('account-a');
        }
        await expectOnlyAccountBLeft(device);
        completedCalls += 1;
      } while (device.stopped);
      expect(completedCalls).toBeGreaterThan(5);
    },
  );

  it('does not block another account while the deletion keeps failing', async () => {
    const { device, app } = await deviceWithTwoAccounts();
    await markersOf(device).mark('account-a', 'confirmed');
    await app.clear();
    const restarted = startApp(device);
    device.stopAfter(0);

    await restarted.clear();
    device.restart();
    expect(device.partitions.size).toBe(2);
    await restarted.selectSubject('account-b');

    expect(restarted.state).toMatchObject({ status: 'ready', partition: { subject: 'account-b' } });
    await expectOnlyAccountBLeft(device);
  });

  it('reopens no partition of any account whose deletion it finished', async () => {
    const { device } = await deviceWithTwoAccounts();
    await markersOf(device).mark('account-a', 'confirmed');
    await markersOf(device).mark('account-b', 'confirmed');
    const restarted = startApp(device);
    await restarted.clear();

    for (const subject of ['account-a', 'account-b']) {
      await restarted.selectSubject(subject);
      expect(restarted.state).toMatchObject({ reason: 'profile-erased', cleanup: 'complete' });
    }
    expect(device.partitions.size).toBe(0);
  });

  it.each(Object.entries(nextStarts))(
    'keeps the library of an account when the request never left and %s',
    async (_name, nextStart) => {
      const { device, app } = await deviceWithTwoAccounts();
      await stopBeforeRequest(device, app);

      await nextStart(startApp(device));

      expect([...device.partitions.values()].sort()).toEqual(['account-a', 'account-b']);
      const restarted = startApp(device);
      await expect(restarted.selectSubject('account-a')).resolves.toMatchObject({
        subject: 'account-a',
      });
    },
  );

  it('keeps the library for a mark that an older version stored', async () => {
    const { device } = await deviceWithTwoAccounts();
    device.marks.set('account-a', '1');

    await startApp(device).clear();

    expect([...device.partitions.values()]).toContain('account-a');
  });

  it('is offered for a press while nobody is signed in', async () => {
    const { device, app } = await deviceWithTwoAccounts();
    await stopBeforeRequest(device, app);
    const restarted = startApp(device);
    await restarted.selectSubject('account-b');
    expect(restarted.unansweredErasures).toEqual([]);

    await restarted.clear();
    await vi.waitFor(() => {
      expect(restarted.unansweredErasures).toMatchObject([{ subject: 'account-a' }]);
    });
    await restarted.deleteUnansweredErasures();

    expect(restarted.unansweredErasures).toEqual([]);
    await expectOnlyAccountBLeft(device);
  });

  it('stays offered when the press could not delete it', async () => {
    const { device, app } = await deviceWithTwoAccounts();
    await stopBeforeRequest(device, app);
    const restarted = startApp(device);
    await restarted.clear();
    device.stopAfter(0);

    await expect(restarted.deleteUnansweredErasures()).rejects.toThrow(STORAGE_FAILURE);

    expect(restarted.unansweredErasures).toMatchObject([{ subject: 'account-a' }]);
  });

  it('ends without a deletion when the server names the account again', async () => {
    const { device, app } = await deviceWithTwoAccounts();
    await stopBeforeRequest(device, app);
    const restarted = startApp(device);
    await restarted.selectSubject('account-a');

    await restarted.confirmProfileExists('account-a');

    expect([...device.marks]).toEqual([]);
    expect(device.partitions.size).toBe(2);
  });

  it('keeps a receipt when the server names the account again', async () => {
    const { device } = await deviceWithTwoAccounts();
    device.marks.set('account-a', 'confirmed');

    await startApp(device).confirmProfileExists('account-a');

    expect([...device.marks]).toEqual([['account-a', 'confirmed']]);
  });

  it('leaves a deletion alone that still waits for the server', async () => {
    const { device, app } = await deviceWithTwoAccounts();
    await markersOf(device).mark('account-a', 'asked');

    await app.selectSubject('account-b');

    expect([...device.partitions.values()]).toContain('account-a');
    expect([...device.marks]).toEqual([['account-a', 'asked']]);
  });
});

describe('a profile the server erased while it was open', () => {
  it.each<[string, () => Promise<void>]>([
    ['fails', () => Promise.reject(new Error(STORAGE_FAILURE))],
    ['is cut off by the end of the app', () => new Promise(() => undefined)],
  ])('is deleted on the next start when its deletion %s', async (_name, erase) => {
    const { device } = await deviceWithTwoAccounts();
    const erasing = vi.fn(erase);
    const app = startApp(device, { erase: erasing, erasureMarker: NO_MARKERS });
    await app.selectSubject('account-a');
    app.handleProfileErased('account-a').catch(() => undefined);
    await vi.waitFor(() => {
      expect(erasing).toHaveBeenCalledOnce();
    });
    await startApp(device, { erasureMarker: NO_MARKERS }).selectSubject('account-b');

    await expectOnlyAccountBLeft(device);
  });

  it.each([
    ['read', false],
    ['write', false],
    ['read', true],
    ['write', true],
  ] as const)(
    'is deleted and reported when the registry cannot %s, with a marker: %s',
    async (broken, isMarked) => {
      const { device } = await deviceWithTwoAccounts();
      let isBroken = false;
      const fail = () => Promise.reject(new Error(STORAGE_FAILURE));
      const registry: ScopedPersistenceRegistryStore = {
        read: () => (isBroken && broken === 'read' ? fail() : device.registry.read()),
        write: (serialized) =>
          isBroken && broken === 'write' ? fail() : device.registry.write(serialized),
        withLock: (operation) => operation(),
      };
      const app = startApp(device, { registry });
      await app.selectSubject('account-a');
      if (isMarked) device.marks.set('account-a', 'confirmed');
      isBroken = true;

      await expect(app.handleProfileErased('account-a')).rejects.toThrow(STORAGE_FAILURE);

      expect([...device.partitions.values()]).toEqual(['account-b']);
      expect(app.state).toMatchObject({ reason: 'profile-erased', cleanup: 'failed' });
    },
  );

  it.each([
    ['read', false],
    ['write', false],
    ['read', true],
    ['write', true],
  ] as const)(
    'is closed, deleted and reported when a registry %s never returns, with a marker: %s',
    async (hanging, isMarked) => {
      const { device } = await deviceWithTwoAccounts();
      let isHanging = false;
      const never = () => new Promise<never>(() => undefined);
      const registry: ScopedPersistenceRegistryStore = {
        read: () => (isHanging && hanging === 'read' ? never() : device.registry.read()),
        write: (serialized) =>
          isHanging && hanging === 'write' ? never() : device.registry.write(serialized),
        withLock: (operation) => operation(),
      };
      const close = vi.fn(() => Promise.resolve());
      const app = startApp(device, { registry, open: () => Promise.resolve({ close }) });
      await app.selectSubject('account-a');
      if (isMarked) device.marks.set('account-a', 'confirmed');
      isHanging = true;
      vi.useFakeTimers();
      try {
        const failed = expect(app.handleProfileErased('account-a')).rejects.toThrow();
        await vi.advanceTimersByTimeAsync(1);
        expect(close).toHaveBeenCalledOnce();
        await vi.advanceTimersByTimeAsync(REGISTRY_LIMIT_MS);
        expect([...device.partitions.values()]).toEqual(['account-b']);
        await vi.advanceTimersByTimeAsync(REGISTRY_LIMIT_MS);
        await failed;
        expect(app.state).toMatchObject({ reason: 'profile-erased', cleanup: 'failed' });

        const signedOut = app.clear();
        await vi.advanceTimersByTimeAsync(4 * REGISTRY_LIMIT_MS);
        await signedOut;
        expect(app.state).toEqual({ status: 'signed-out' });
      } finally {
        vi.useRealTimers();
      }
    },
  );

  it('reports marks that failed at the call and before the deletion that worked', async () => {
    const { device } = await deviceWithTwoAccounts();
    const app = startApp(device);
    await app.selectSubject('account-a');
    vi.spyOn(device.registry, 'write')
      .mockRejectedValueOnce(new Error(STORAGE_FAILURE))
      .mockRejectedValueOnce(new Error(STORAGE_FAILURE));

    await expect(app.handleProfileErased('account-a')).rejects.toThrow(STORAGE_FAILURE);

    await expectOnlyAccountBLeft(device);
    expect(app.state).toMatchObject({ reason: 'profile-erased', cleanup: 'failed' });
  });
});
