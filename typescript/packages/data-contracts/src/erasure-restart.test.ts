import { describe, expect, it, vi } from 'vitest';

import { eraseProductProfile, type ProfileErasureMarkerStore } from './erasure.js';
import {
  InMemoryScopedPersistenceRegistryStore,
  listScopedPersistenceRegistryEntries,
  type ScopedPersistenceRegistryStore,
} from './identity.js';
import {
  ScopedPersistenceLifecycle,
  type ClosableScopedPersistence,
  type ScopedPersistenceLifecycleOptions,
} from './scoped-lifecycle.js';

const NAMESPACE = 'example';
const REGISTRY_LIMIT_MS = 5000;
const STORAGE_FAILURE = 'storage failure';
const NO_MARKERS: ProfileErasureMarkerStore = {
  mark: () => Promise.resolve(),
  isMarked: () => Promise.resolve(false),
  clear: () => Promise.resolve(),
};

/** What stays on the device when the app stops. `storageCalls` counts every write and delete. */
class Device {
  public readonly partitions = new Map<string, string>();
  public readonly marked = new Set<string>();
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
    mark: (subject) => device.change(() => void device.marked.add(subject)),
    isMarked: (subject) => Promise.resolve(device.marked.has(subject)),
    clear: (subject) => device.change(() => void device.marked.delete(subject)),
  };
}

type Options = Partial<ScopedPersistenceLifecycleOptions<ClosableScopedPersistence>>;

function startApp(device: Device, options: Options = {}) {
  const registry: ScopedPersistenceRegistryStore = {
    read: () => device.registry.read(),
    write: (serialized) => device.change(() => device.registry.write(serialized)),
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

async function expectOnlyAccountBLeft(device: Device): Promise<void> {
  expect([...device.partitions.values()]).toEqual(['account-b']);
  expect([...device.marked]).toEqual([]);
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

        await nextStart(startApp(device));

        await expectOnlyAccountBLeft(device);
        completedCalls += 1;
      } while (device.stopped);
      expect(completedCalls).toBeGreaterThan(5);
    },
  );

  it('does not block another account while the deletion keeps failing', async () => {
    const { device, app } = await deviceWithTwoAccounts();
    await markersOf(device).mark('account-a');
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
    await markersOf(device).mark('account-a');
    await markersOf(device).mark('account-b');
    const restarted = startApp(device);
    await restarted.clear();

    for (const subject of ['account-a', 'account-b']) {
      await restarted.selectSubject(subject);
      expect(restarted.state).toMatchObject({ reason: 'profile-erased', cleanup: 'complete' });
    }
    expect(device.partitions.size).toBe(0);
  });

  it('leaves a deletion alone that still waits for the server', async () => {
    const { device, app } = await deviceWithTwoAccounts();
    await markersOf(device).mark('account-a');

    await app.selectSubject('account-b');

    expect([...device.partitions.values()]).toContain('account-a');
    expect([...device.marked]).toEqual(['account-a']);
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
      };
      const app = startApp(device, { registry });
      await app.selectSubject('account-a');
      if (isMarked) device.marked.add('account-a');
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
      };
      const close = vi.fn(() => Promise.resolve());
      const app = startApp(device, { registry, open: () => Promise.resolve({ close }) });
      await app.selectSubject('account-a');
      if (isMarked) device.marked.add('account-a');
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
