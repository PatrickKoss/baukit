import { describe, expect, it } from 'vitest';

import { eraseProductProfile, type ProfileErasureMarkerStore } from './erasure.js';
import {
  InMemoryScopedPersistenceRegistryStore,
  listScopedPersistenceRegistryEntries,
  type ScopedPersistenceRegistryStore,
} from './identity.js';
import { ScopedPersistenceLifecycle } from './scoped-lifecycle.js';

const NAMESPACE = 'example';
const STORAGE_FAILURE = 'storage failure';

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

function startApp(device: Device) {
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
