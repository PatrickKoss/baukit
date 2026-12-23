import { resolveActiveMenuEntry } from '@baukit/navigation';
import { expect, it, vi } from 'vitest';

import { profileMenu } from './profile-menu';
import { settingsCopy } from './settings/copy';

const SIGNED_IN = { authenticated: true, signingOut: false, signOut: vi.fn() };

it('puts sign out last and leaves it out while signed out', () => {
  const signOut = vi.fn(() => Promise.resolve());
  const { menu } = profileMenu(settingsCopy.de, { ...SIGNED_IN, signOut });

  expect(menu?.map(({ label }) => label)).toEqual(['Profil', 'App-Einstellungen', 'Abmelden']);
  menu?.at(-1)?.onSelect?.();
  expect(signOut).toHaveBeenCalledOnce();

  const signedOut = profileMenu(settingsCopy.en, { ...SIGNED_IN, authenticated: false, signOut });
  expect(signedOut.menu?.map(({ id }) => id)).toEqual(['profile', 'settings']);
});

it.each([
  ['en', 'Signing out…'],
  ['de', 'Du wirst abgemeldet…'],
] as const)('disables sign out while it runs (%s)', (language, label) => {
  const { menu } = profileMenu(settingsCopy[language], { ...SIGNED_IN, signingOut: true });

  expect(menu?.at(-1)).toMatchObject({ id: 'sign-out', label, disabled: true });
});

it.each([
  ['/', undefined],
  ['/#identity-title', 'profile'],
  ['/?page=settings', 'settings'],
  ['/?page=settings#settings-about-title', 'settings'],
])('marks the entry of the page at %s', (address, current) => {
  const { menu } = profileMenu(settingsCopy.en, SIGNED_IN);

  expect(resolveActiveMenuEntry(menu ?? [], address)?.id).toBe(current);
});
