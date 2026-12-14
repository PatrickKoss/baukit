import { resolveActiveMenuEntry } from '@baukit/navigation';
import { expect, it, vi } from 'vitest';

import { profileMenu } from './profile-menu';
import { settingsCopy } from './settings/copy';

it('puts sign out last and leaves it out while signed out', () => {
  const signOut = vi.fn(() => Promise.resolve());
  const { menu } = profileMenu(settingsCopy.de.menu, { authenticated: true, signOut });

  expect(menu?.map(({ label }) => label)).toEqual(['Profil', 'App-Einstellungen', 'Abmelden']);
  menu?.at(-1)?.onSelect?.();
  expect(signOut).toHaveBeenCalledOnce();

  const signedOut = profileMenu(settingsCopy.en.menu, { authenticated: false, signOut });
  expect(signedOut.menu?.map(({ id }) => id)).toEqual(['profile', 'settings']);
});

it.each([
  ['/', undefined],
  ['/#identity-title', 'profile'],
  ['/?page=settings', 'settings'],
  ['/?page=settings#settings-about-title', 'settings'],
])('marks the entry of the page at %s', (address, current) => {
  const { menu } = profileMenu(settingsCopy.en.menu, { authenticated: true, signOut: vi.fn() });

  expect(resolveActiveMenuEntry(menu ?? [], address)?.id).toBe(current);
});
