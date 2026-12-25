import { describe, expect, it } from 'vitest';

import { account, DAY, device } from './test-support/accounts-on-device.js';

const token = (tokenId: string, sessionId = 'session-1') =>
  account('a', DAY, { tokenId, sessionId });

/** Two tabs of one profile. Each renewed the session, and the provider answered both in one second. */
async function twoTabs({ first = token('first'), second = token('second') } = {}) {
  const disk = device();
  const firstTab = disk.start();
  const secondTab = disk.start();
  await firstTab.selectSubject('profile-a', first);
  await secondTab.selectSubject('profile-a', second);
  return { ...disk, firstTab, secondTab };
}

describe('an erased profile that two tabs confirmed in the same second', () => {
  it('is deleted when the refused token is the last confirmation, although another tab closed', async () => {
    const { firstTab, left } = await twoTabs();

    await firstTab.handleSessionExpired('profile-a');
    await firstTab.handleAccountErased({ account: token('second') });

    expect(await left()).toEqual([]);
  });

  it('is deleted by a later start after both tabs closed', async () => {
    const { firstTab, secondTab, start, left } = await twoTabs();
    await secondTab.clear();
    await firstTab.clear();

    await start().handleAccountErased({ account: token('second') });

    expect(await left()).toEqual([]);
  });

  it.each([
    ['of the same session', 'session-1'],
    ['of another session', 'session-2'],
  ])(
    'is deleted by the tab whose own token is refused after a token %s',
    async (_name, session) => {
      const { firstTab, left } = await twoTabs({ second: token('second', session) });

      await firstTab.clear();
      await firstTab.handleAccountErased({ account: token('first') });

      expect(await left()).toEqual([]);
    },
  );

  it('stays when neither tab confirmed it with the refused token', async () => {
    const { firstTab, left } = await twoTabs();

    await firstTab.clear();
    await firstTab.handleAccountErased({ account: token('third') });

    expect(await left()).toEqual(['profile-a']);
  });

  it('stays when the other tab confirmed it in a later second', async () => {
    const { firstTab, left } = await twoTabs({ second: account('a', DAY + 1) });

    await firstTab.clear();
    await firstTab.handleAccountErased({ account: token('first') });

    expect(await left()).toEqual(['profile-a']);
  });
});

it('deletes a profile again when a late answer to its older token opened it in another tab', async () => {
  const { start, left } = device();
  const app = start();
  await app.selectSubject('profile-a', account('a', DAY + 1));
  await app.clear();
  await app.handleAccountErased({ account: account('a', DAY + 1) });
  expect(await left()).toEqual([]);
  await start().selectSubject('profile-a', account('a', DAY));

  await app.handleAccountErased({ account: account('a', DAY) });

  expect(await left()).toEqual([]);
});
