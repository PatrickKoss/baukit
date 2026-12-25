import { describe, expect, it, vi } from 'vitest';

import { listScopedPersistenceRegistryEntries, ScopedPersistenceLifecycle } from './index.js';
import { account, DAY, device, NAMESPACE } from './test-support/accounts-on-device.js';

type Disk = ReturnType<typeof device>;
type App = ReturnType<Disk['start']>;

const neverEnds = () => new Promise<never>(() => undefined);
const token = account('a', DAY);
const refusal = { account: account('a', DAY + 1) };

/** The app ends when `count` erasures are on record. Its queue stays held, so nothing deletes them. */
async function untilOnRecord({ registry }: Disk, count = 1): Promise<void> {
  await vi.waitFor(async () => {
    const recorded = (await registry.read())?.match(/"erasing":true|"refused":/gu) ?? [];
    expect(recorded).toHaveLength(count);
  });
}

/** Longer than the calls on this in-memory registry take, for a call that must record nothing. */
const longEnough = () => new Promise((resolve) => setTimeout(resolve, 50));

async function deviceWithProfiles(...names: readonly string[]): Promise<Disk> {
  const disk = device();
  const app = disk.start();
  for (const name of names) await app.selectSubject(`profile-${name}`, account(name, DAY));
  await app.clear();
  return disk;
}

/** An app that ends while it opens `subject`, after the data of the partition exists. */
async function openingApp({ partitions, start }: Disk, subject: string): Promise<App> {
  const open = vi.fn((context: { subject: string; storeName: string }) => {
    partitions.set(context.storeName, context.subject);
    return neverEnds();
  });
  const app = start({ open });
  void app.selectSubject(subject, account(subject.replace('profile-', ''), DAY));
  await vi.waitFor(() => {
    expect(open).toHaveBeenCalledOnce();
  });
  return app;
}

const nextStarts: [string, (app: App) => Promise<unknown>][] = [
  ['nobody signs in', (app) => app.clear()],
  ['another account signs in', (app) => app.selectSubject('profile-c', account('c', DAY))],
];

describe.each(nextStarts)(
  'an erasure cut off by the end of the app, when %s next',
  (_name, next) => {
    async function leftAfterNextStart({ start, left }: Disk): Promise<readonly string[]> {
      await next(start());
      return (await left()).filter((subject) => subject !== 'profile-c');
    }

    it.each([
      ['the profile opened', 'profile-a', ['profile-b']],
      ['another profile opened', 'profile-b', ['profile-b']],
    ])('handleProfileErased deletes the data although %s', async (_step, opening, expected) => {
      const disk = await deviceWithProfiles('a', 'b');
      const app = await openingApp(disk, opening);

      void app.handleProfileErased('profile-a');
      await untilOnRecord(disk);

      expect(await leftAfterNextStart(disk)).toEqual(expected);
    });

    it.each([
      ['the profile opened', 'profile-a', { ...refusal, profileId: 'profile-a' }],
      ['another profile opened', 'profile-b', { ...refusal, profileId: 'profile-a' }],
      ['another profile opened and the report names none', 'profile-b', refusal],
    ])('handleAccountErased deletes the data although %s', async (_step, opening, erased) => {
      const disk = await deviceWithProfiles('a', 'b');
      const app = await openingApp(disk, opening);

      void app.handleAccountErased(erased);
      await untilOnRecord(disk);

      expect(await leftAfterNextStart(disk)).toEqual(['profile-b']);
    });

    it('handleAccountErased deletes the data of a partition that was closing', async () => {
      const disk = await deviceWithProfiles('b');
      const reset = vi.fn<() => Promise<void>>(() => Promise.resolve());
      const app = disk.start({ resetUserScopedState: reset });
      await app.selectSubject('profile-a', token);
      reset.mockImplementation(neverEnds);
      void app.clear();

      void app.handleAccountErased(refusal);
      await untilOnRecord(disk);

      expect(await leftAfterNextStart(disk)).toEqual(['profile-b']);
    });

    it('keeps a profile that a newer token confirmed before the report', async () => {
      const disk = await deviceWithProfiles('a', 'b');
      const app = await openingApp(disk, 'profile-b');
      void app.selectSubject('profile-a', account('a', DAY + 2));
      void app.clear();

      void app.handleAccountErased(refusal);
      await longEnough();

      expect(await leftAfterNextStart(disk)).toEqual(['profile-a', 'profile-b']);
    });

    it('keeps a profile that another tab confirms with a newer token after the report', async () => {
      const disk = await deviceWithProfiles('a', 'b');
      const app = await openingApp(disk, 'profile-b');
      void app.handleAccountErased(refusal);
      await untilOnRecord(disk);

      await disk.start().selectSubject('profile-a', account('a', DAY + 2));

      expect(await leftAfterNextStart(disk)).toEqual(['profile-a', 'profile-b']);
    });
  },
);

it('a profile that never got as far as the registry leaves nothing behind', async () => {
  const { partitions, registry, start } = device();
  const app = start({ resetUserScopedState: neverEnds });
  void app.selectSubject('profile-a', token);

  void app.handleProfileErased('profile-a');
  await longEnough();
  await start().clear();

  expect([...partitions]).toEqual([]);
  const entries = await listScopedPersistenceRegistryEntries({ namespace: NAMESPACE, registry });
  expect(entries).toEqual([]);
});

it('erasures that two tabs report at once both stay on record', async () => {
  const disk = await deviceWithProfiles('a', 'b', 'c');
  const tabs = [await openingApp(disk, 'profile-c'), await openingApp(disk, 'profile-c')];

  void tabs[0]?.handleProfileErased('profile-a');
  void tabs[1]?.handleProfileErased('profile-b');
  await untilOnRecord(disk, 2);
  await disk.start().clear();

  expect(await disk.left()).toEqual(['profile-c']);
});

it('reports the deletion although a running transition did it first', async () => {
  const disk = await deviceWithProfiles('a', 'b');
  let goOn: () => void = () => undefined;
  const held = new Promise<void>((resolve) => {
    goOn = resolve;
  });
  const app = disk.start({ resetUserScopedState: () => held });
  void app.selectSubject('profile-b', account('b', DAY));

  const report = app.handleAccountErased(refusal);
  await untilOnRecord(disk);
  goOn();

  await expect(report).resolves.toBe('erased');
  expect(await disk.left()).toEqual(['profile-b']);
});

it('an app without an erase hook records nothing about a profile that is not selected', async () => {
  const disk = await deviceWithProfiles('a', 'b');
  const startWithoutHook = () =>
    new ScopedPersistenceLifecycle({
      namespace: NAMESPACE,
      registry: disk.registry,
      open: () => Promise.resolve({ close: () => Promise.resolve() }),
      resetUserScopedState: () => undefined,
    });
  const app = startWithoutHook();
  await app.selectSubject('profile-b', account('b', DAY));

  await expect(app.handleProfileErased('profile-a')).rejects.toThrow('erase hook');
  const next = startWithoutHook();
  await next.selectSubject('profile-a', token);

  expect(next.state.status).toBe('ready');
});
