import { describe, expect, it } from 'vitest';

import { eraseProductProfile, type ProfileErasureMarkerStore } from './erasure.js';
import {
  InMemoryScopedPersistenceRegistryStore,
  listScopedPersistenceRegistryEntries,
} from './identity.js';
import {
  ScopedPersistenceLifecycle,
  type ClosableScopedPersistence,
  type ScopedPersistenceLifecycleOptions,
  type TokenAccount,
} from './scoped-lifecycle.js';

const NAMESPACE = 'example';
const ERASED = { status: 'blocked', reason: 'profile-erased' };

type Options = Partial<ScopedPersistenceLifecycleOptions<ClosableScopedPersistence>>;

function signal() {
  let send: () => void = () => undefined;
  const sent = new Promise<void>((resolve) => {
    send = resolve;
  });
  return { sent, send };
}

/** What stays on the device between two starts of the app. */
class Device {
  public readonly partitions = new Map<string, string>();
  public readonly marked = new Set<string>();
  public readonly registry = new InMemoryScopedPersistenceRegistryStore();

  public readonly markers: ProfileErasureMarkerStore = {
    mark: (subject) => Promise.resolve(void this.marked.add(subject)),
    isMarked: (subject) => Promise.resolve(this.marked.has(subject)),
    clear: (subject) => Promise.resolve(void this.marked.delete(subject)),
  };

  public start(options: Options = {}) {
    return new ScopedPersistenceLifecycle({
      namespace: NAMESPACE,
      registry: this.registry,
      digest: (value) => Promise.resolve((value.endsWith('account-a') ? 'a' : 'b').repeat(64)),
      erasureMarker: this.markers,
      open: ({ subject, storeName }) => {
        this.partitions.set(storeName, subject);
        return Promise.resolve({ close: () => Promise.resolve() });
      },
      erase: ({ storeName }) => Promise.resolve(void this.partitions.delete(storeName)),
      resetUserScopedState: () => undefined,
      ...options,
    });
  }

  /** Starts the app so that it stops at the given step until `goOn` runs. */
  public startWithPause(pauseAt: string) {
    const reached = signal();
    const paused = signal();
    let reads = 0;
    const pass = async (step: string): Promise<void> => {
      if (step !== pauseAt) return;
      reached.send();
      await paused.sent;
    };
    const app = this.start({
      registry: {
        read: async () => {
          reads += 1;
          await pass(`registry read ${String(reads)}`);
          return this.registry.read();
        },
        write: (serialized) => this.registry.write(serialized),
      },
      resetUserScopedState: () => pass('reset'),
    });
    return { app, reached: reached.sent, goOn: paused.send };
  }

  public async expectOnlyAccountBLeft(): Promise<void> {
    expect([...this.partitions.values()]).toEqual(['account-b']);
    expect([...this.marked]).toEqual([]);
    const { registry } = this;
    const entries = await listScopedPersistenceRegistryEntries({ namespace: NAMESPACE, registry });
    expect(entries.map(({ subject }) => subject)).toEqual(['account-b']);
  }
}

/** An earlier start of the app opened both accounts. */
async function usedDevice(account?: TokenAccount, options?: Options): Promise<Device> {
  const device = new Device();
  const app = device.start(options);
  await app.selectSubject('account-a', account);
  await app.selectSubject('account-b');
  return device;
}

async function expectRefused(app: ReturnType<Device['start']>, cleanup: string): Promise<void> {
  expect(app.state).toMatchObject({ ...ERASED, cleanup });
  await expect(app.selectSubject('account-a')).resolves.toBeUndefined();
  expect(app.state).toMatchObject({ ...ERASED, cleanup });
}

describe('a profile erased before its partition is open', () => {
  it.each(['reset', 'registry read 1', 'registry read 2', 'registry read 3'])(
    'loses the data of an earlier start when the opening is at %s',
    async (pauseAt) => {
      const device = await usedDevice();
      const { app, reached, goOn } = device.startWithPause(pauseAt);
      const opening = app.selectSubject('account-a');
      await reached;

      const erasing = app.handleProfileErased('account-a');
      goOn();

      await expect(opening).resolves.toBeUndefined();
      await erasing;
      await expectRefused(app, 'complete');
      await device.expectOnlyAccountBLeft();
    },
  );

  it('loses its data when an account deletion ends during the opening', async () => {
    const device = await usedDevice();
    const { app, reached, goOn } = device.startWithPause('registry read 2');
    const opening = app.selectSubject('account-a');
    await reached;

    const result = await eraseProductProfile({
      erasureMarker: { subject: 'account-a', store: device.markers },
      eraseServerProfile: () => Promise.resolve({ operationId: 'op', status: 'completed' }),
      eraseLocalPartition: () => {
        const erasing = app.handleProfileErased('account-a');
        goOn();
        return erasing;
      },
      signOut: () => Promise.resolve(),
    });
    await opening;

    expect(result.status).toBe('erased');
    await expectRefused(app, 'complete');
    await device.expectOnlyAccountBLeft();
  });

  const account = {
    issuer: 'https://id.example',
    subject: 'login-a',
    tokenIssuedAt: 1000,
    tokenId: 'token-a',
  };
  it.each([
    ['no recorded account', undefined],
    ['a recorded account', account],
  ])('loses its data as the first call of a new process with %s', async (_name, recorded) => {
    const device = await usedDevice(recorded);
    const app = device.start();

    await app.handleProfileErased('account-a');

    await expectRefused(app, 'complete');
    await device.expectOnlyAccountBLeft();
  });

  it('loses its data in a store that the product named', async () => {
    const resolveStore = (subject: string) => Promise.resolve({ storeName: `own-${subject}` });
    const device = await usedDevice(undefined, { resolveStore });

    await device.start({ resolveStore }).handleProfileErased('account-a');

    expect([...device.partitions.values()]).toEqual(['account-b']);
  });

  it('is finished by the next start when the deletion fails', async () => {
    const device = await usedDevice();
    const app = device.start({ erase: () => Promise.reject(new Error('busy')) });
    await expect(app.handleProfileErased('account-a')).rejects.toThrow('busy');
    await expectRefused(app, 'failed');

    await device.start().selectSubject('account-b');

    await device.expectOnlyAccountBLeft();
  });

  it('ends as complete and deletes nothing when this device never had it', async () => {
    const device = new Device();
    const deleted: string[] = [];
    const app = device.start({
      erase: ({ subject }) => Promise.resolve(void deleted.push(subject)),
    });

    await app.handleProfileErased('account-a');

    expect(app.state).toMatchObject({ ...ERASED, cleanup: 'complete' });
    expect(deleted).toEqual([]);
  });

  it('is reported as failed and stays marked when the registry cannot be read', async () => {
    const device = await usedDevice();
    device.marked.add('account-a');
    const unreadable = () => Promise.reject(new Error('unreadable'));
    const app = device.start({
      registry: { read: unreadable, write: unreadable },
    });

    await expect(app.handleProfileErased('account-a')).rejects.toThrow('unreadable');

    await expectRefused(app, 'failed');
    expect([...device.partitions.values()]).toEqual(['account-b']);
    expect([...device.marked]).toEqual(['account-a']);
    await device.start().clear();
    await device.expectOnlyAccountBLeft();
  });
});
