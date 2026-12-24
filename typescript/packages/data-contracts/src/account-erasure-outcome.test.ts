import { describe, expect, it } from 'vitest';

import type { ErasedProfile } from './index.js';
import { account, DAY, device, deviceWithTwoAccounts } from './test-support/accounts-on-device.js';

const erased = { profileId: 'profile-a', account: account('a', DAY) };

describe('handleAccountErased with every partition closed', () => {
  it.each<[string, ErasedProfile]>([
    ['the profile of the account', erased],
    ['the account of the confirming token', { account: account('a', DAY) }],
  ])('returns erased for %s', async (_name, report) => {
    const { start, left } = await deviceWithTwoAccounts();
    const app = start();

    await expect(app.handleAccountErased(report)).resolves.toBe('erased');
    expect(await left()).toEqual(['profile-b']);
    await expect(app.handleAccountErased(report)).resolves.toBe('not-found');
  });

  it.each<[string, ErasedProfile]>([
    ['a counter as profile ID', { ...erased, profileId: '3' }],
    ['the subject of the token as profile ID', { ...erased, profileId: 'a' }],
    ['the profile of another account', { ...erased, profileId: 'profile-b' }],
    ['an account that never used this device', { account: account('c', DAY) }],
    ['a profile without an account', { profileId: 'profile-a' }],
    ['an unreadable account', { ...erased, account: account('a', Number.NaN) }],
  ])('returns not-found for %s', async (_name, report) => {
    const { start, left } = await deviceWithTwoAccounts();

    await expect(start().handleAccountErased(report)).resolves.toBe('not-found');

    expect(await left()).toEqual(['profile-a', 'profile-b']);
  });

  it('returns not-found for a partition without a recorded owner', async () => {
    const { start, left } = device();
    await start().selectSubject('profile-a');

    await expect(start().handleAccountErased(erased)).resolves.toBe('not-found');

    expect(await left()).toEqual(['profile-a']);
  });

  it.each<[string, ErasedProfile]>([
    ['the profile after a newer token confirmed it', erased],
    ['the account after a newer token confirmed the profile', { account: account('a', DAY) }],
    [
      'the account after another session confirmed the profile',
      { account: account('a', DAY + 2, { sessionId: 'old' }) },
    ],
  ])('returns kept for %s', async (_name, report) => {
    const { start, left } = device();
    await start().selectSubject('profile-a', account('a', DAY + 1, { sessionId: 'new' }));

    await expect(start().handleAccountErased(report)).resolves.toBe('kept');

    expect(await left()).toEqual(['profile-a']);
  });
});

describe('handleAccountErased with the partition of the account selected', () => {
  it('returns waits-for-close with its profile ID, and closing deletes it', async () => {
    const { start, left } = await deviceWithTwoAccounts();
    const app = start();
    await app.selectSubject('profile-a', account('a', DAY));

    await expect(app.handleAccountErased(erased)).resolves.toBe('waits-for-close');
    expect(await left()).toEqual(['profile-a', 'profile-b']);
    await app.selectSubject('profile-b', account('b', DAY));

    expect(await left()).toEqual(['profile-b']);
  });

  it('returns waits-for-close while its first partition on this device opens', async () => {
    const { start, left } = device();
    const app = start();

    const erasure = app.handleAccountErased(erased);
    const opening = app.selectSubject('profile-a', account('a', DAY));
    await expect(erasure).resolves.toBe('waits-for-close');
    await opening;
    await app.clear();

    expect(await left()).toEqual([]);
  });

  it('returns kept without a profile ID, and closing keeps it', async () => {
    const { start, left } = await deviceWithTwoAccounts();
    const app = start();
    await app.selectSubject('profile-a', account('a', DAY));

    await expect(app.handleAccountErased({ account: account('a', DAY) })).resolves.toBe('kept');
    await app.selectSubject('profile-b', account('b', DAY));

    expect(await left()).toEqual(['profile-a', 'profile-b']);
  });

  it('returns not-found when the app opened it without its account', async () => {
    const { start, left } = device();
    const app = start();
    await app.selectSubject('profile-a');

    await expect(app.handleAccountErased(erased)).resolves.toBe('not-found');
    await app.clear();

    expect(await left()).toEqual(['profile-a']);
  });
});
