import { describe, expect, it, vi } from 'vitest';

import {
  listScopedPersistenceRegistryEntries,
  type OpenScopedPersistenceContext,
  type TokenAccount,
} from './index.js';
import { account, DAY, device, NAMESPACE } from './test-support/accounts-on-device.js';

const refused = { profileId: 'profile-a', account: account('a', DAY + 1) };
const neverEnds = () => new Promise<never>(() => undefined);

/** The app ended after the server refused profile-a, before its partition closed. */
async function deviceWithRefusedProfile() {
  const disk = device();
  await disk.start().selectSubject('profile-b', account('b', DAY));
  const app = disk.start();
  await app.selectSubject('profile-a', account('a', DAY));
  await expect(app.handleAccountErased(refused)).resolves.toBe('waits-for-close');
  expect(await disk.left()).toEqual(['profile-a', 'profile-b']);
  return { ...disk, app };
}

type App = Awaited<ReturnType<typeof deviceWithRefusedProfile>>['app'];

describe('an erased profile whose partition was open when the app ended', () => {
  it.each<[string, (app: App) => Promise<unknown>]>([
    ['nobody signs in', (app) => app.clear()],
    ['another account signs in', (app) => app.selectSubject('profile-b', account('b', DAY))],
    ['the session is expired', (app) => app.handleSessionExpired('profile-b')],
  ])('is deleted at the next start when %s', async (_name, nextStart) => {
    const { start, left } = await deviceWithRefusedProfile();

    await nextStart(start());

    expect(await left()).toEqual(['profile-b']);
  });

  it.each<[string, TokenAccount | undefined]>([
    ['the token that confirmed it', account('a', DAY)],
    ['the refused token', refused.account],
    ['no token', undefined],
  ])('is deleted and not opened when it is selected with %s', async (_name, token) => {
    const { start, left } = await deviceWithRefusedProfile();
    const app = start();

    await app.selectSubject('profile-a', token);

    expect(app.state).toMatchObject({ reason: 'profile-erased', cleanup: 'complete' });
    expect(await left()).toEqual(['profile-b']);
  });

  it('stays when a newer token confirms it, also at later starts', async () => {
    const { start, left } = await deviceWithRefusedProfile();
    const app = start();

    await app.selectSubject('profile-a', account('a', DAY + 2));
    expect(app.state.status).toBe('ready');
    await app.clear();
    await start().clear();

    expect(await left()).toEqual(['profile-a', 'profile-b']);
  });

  it('stays when the registry could not store the newer confirmation at once', async () => {
    const { registry, start, left } = await deviceWithRefusedProfile();
    const app = start();
    vi.spyOn(registry, 'write').mockRejectedValueOnce(new Error('full'));

    await app.selectSubject('profile-a', account('a', DAY + 2));
    await app.clear();

    expect(await left()).toEqual(['profile-a', 'profile-b']);
  });

  it('stays when a newer token confirmed it while it was open', async () => {
    const { app, start, left } = await deviceWithRefusedProfile();

    await app.selectSubject('profile-a', account('a', DAY + 2));
    await app.listSignedOutPartitions();
    await start().clear();

    expect(await left()).toEqual(['profile-a', 'profile-b']);
  });

  it('is deleted although a report of an older token followed', async () => {
    const { app, start, left } = await deviceWithRefusedProfile();

    await app.handleAccountErased({ ...refused, account: account('a', DAY) });
    await start().selectSubject('profile-a', account('a', DAY));

    expect(await left()).toEqual(['profile-b']);
  });

  it('is deleted when the report came while its first partition opened', async () => {
    const { partitions, registry, start } = device();
    const open = vi.fn(({ subject, storeName }: OpenScopedPersistenceContext) => {
      partitions.set(storeName, subject);
      return neverEnds();
    });
    const app = start({ open });
    const report = app.handleAccountErased(refused);
    void app.selectSubject('profile-a', account('a', DAY));
    await expect(report).resolves.toBe('waits-for-close');
    await vi.waitFor(() => {
      expect(open).toHaveBeenCalledOnce();
    });

    await start().clear();

    expect([...partitions]).toEqual([]);
    const entries = await listScopedPersistenceRegistryEntries({ namespace: NAMESPACE, registry });
    expect(entries).toEqual([]);
  });

  it.each([undefined, account('other', DAY)])(
    'is not mixed up with a partition of owner %j',
    async (owner) => {
      const { start, left } = device();
      const app = start();
      await app.selectSubject('profile-a', owner);

      await expect(app.handleAccountErased(refused)).resolves.toBe('not-found');
      await start().clear();

      expect(await left()).toEqual(['profile-a']);
    },
  );
});

describe('an erased profile that was open in one of two tabs', () => {
  it('is deleted when both tabs start again at once', async () => {
    const { partitions, start, left } = await deviceWithRefusedProfile();
    const steps: string[] = [];
    const openTab = () =>
      start({
        open: ({ subject, storeName }) => {
          steps.push(`open ${subject}`);
          partitions.set(storeName, subject);
          return Promise.resolve({ close: () => Promise.resolve() });
        },
        erase: ({ subject, storeName }) => {
          steps.push(`erase ${subject}`);
          partitions.delete(storeName);
          return Promise.resolve();
        },
      });
    const tabs = [openTab(), openTab()];

    await Promise.all([
      tabs[0]?.selectSubject('profile-a', account('a', DAY)),
      tabs[1]?.selectSubject('profile-b', account('b', DAY)),
    ]);

    expect(steps.find((step) => step.endsWith('profile-a'))).toBe('erase profile-a');
    expect(await left()).toContain('profile-b');
    expect(tabs[1]?.current()?.subject).toBe('profile-b');
  });

  it('is deleted when the tab that never got the report closes it', async () => {
    const disk = device();
    const other = disk.start();
    await other.selectSubject('profile-a', account('a', DAY));
    const reporting = disk.start();
    await reporting.selectSubject('profile-a', account('a', DAY));
    await reporting.handleAccountErased(refused);

    await other.clear();

    expect(await disk.left()).toEqual([]);
  });

  it.each<[string, TokenAccount]>([
    ['the same token', account('a', DAY)],
    ['a newer token', account('a', DAY + 2)],
  ])('is deleted after a crash in the middle, also when %s selects it', async (_name, token) => {
    const { start, left } = await deviceWithRefusedProfile();
    const erase = vi.fn(neverEnds);
    void start({ erase }).selectSubject('profile-a', account('a', DAY));
    await vi.waitFor(() => {
      expect(erase).toHaveBeenCalledOnce();
    });

    await start().selectSubject('profile-a', token);

    expect(await left()).toEqual(['profile-b']);
  });

  it('is deleted after a crash in the middle of closing it', async () => {
    const { start, left } = await deviceWithRefusedProfile();
    const erase = vi.fn(neverEnds);
    void start({ erase }).clear();
    await vi.waitFor(() => {
      expect(erase).toHaveBeenCalledOnce();
    });

    await start().clear();

    expect(await left()).toEqual(['profile-b']);
  });
});
