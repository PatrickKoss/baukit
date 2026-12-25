import { expect, it } from 'vitest';

import { accountLeftovers, type ListedAsyncStorage, type ListedWebStorage } from './testing.js';

function webStorage(entries: Record<string, string>): ListedWebStorage {
  const keys = Object.keys(entries);
  return {
    length: keys.length,
    key: (index) => keys[index] ?? null,
    getItem: (key) => entries[key] ?? null,
  };
}

function asyncStorage(entries: Record<string, string>): ListedAsyncStorage {
  return {
    getAllKeys: () => Promise.resolve(Object.keys(entries)),
    getItem: (key) => Promise.resolve(entries[key] ?? null),
  };
}

it.each([
  ['a web storage', webStorage],
  ['an AsyncStorage', asyncStorage],
  ['a map', (entries: Record<string, string>) => new Map(Object.entries(entries))],
])('finds the account in the keys and the values of %s', async (_name, store) => {
  const leftovers = await accountLeftovers({
    stores: {
      device: store({
        'draft:profile-a': '{}',
        'last-sign-in': '{"subject":"account-a"}',
        theme: 'dark',
        streak: '3',
      }),
    },
    account: ['profile-a', 'account-a'],
    deviceKeys: ['theme', 'last-sign-in'],
  });

  expect(leftovers).toEqual([
    { store: 'device', key: 'draft:profile-a', reason: 'account_in_key' },
    { store: 'device', key: 'last-sign-in', reason: 'account_in_value' },
    { store: 'device', key: 'streak', reason: 'unknown_key' },
  ]);
});

it.each([
  ['URL-encoded', 'auth0%7Cjos%C3%A9%22'],
  ['escaped in JSON', JSON.stringify({ subject: 'auth0|josé"' })],
  ['as hex', '61757468307c6a6f73c3a922'],
])('finds an account that is stored %s', async (_name, value) => {
  const leftovers = await accountLeftovers({
    stores: { device: new Map([['record', value]]) },
    account: ['auth0|josé"'],
    deviceKeys: ['record'],
  });
  expect(leftovers).toEqual([{ store: 'device', key: 'record', reason: 'account_in_value' }]);
});

it('reads rows whose values are no strings', async () => {
  const rows = [
    ['row-1', { owner: 'profile-a' }],
    ['row-2', undefined],
    ['row-3', 7],
  ] as const;
  const leftovers = await accountLeftovers({
    stores: { rows },
    account: ['profile-a'],
    deviceKeys: [/^row-/u],
  });
  expect(leftovers).toEqual([{ store: 'rows', key: 'row-1', reason: 'account_in_value' }]);
});

it('allows every key that a pattern with the global flag matches', async () => {
  const leftovers = await accountLeftovers({
    stores: { device: webStorage({ 'hint:a': '1', 'hint:b': '1' }) },
    account: ['profile-a'],
    deviceKeys: [/^hint:/gu],
  });
  expect(leftovers).toEqual([]);
});

it.each([[[]], [['']], [['profile-a', ' ']]])(
  'refuses the account %j, which would find nothing or everything',
  async (account) => {
    await expect(accountLeftovers({ stores: {}, account })).rejects.toThrow(TypeError);
  },
);
