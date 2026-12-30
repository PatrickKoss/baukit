import { render{% if context.auth_enabled %}, screen{% endif %} } from '@testing-library/react-native';
import { Tabs } from 'expo-router';
import { Children } from 'react';
import { useSafeAreaInsets } from 'react-native-safe-area-context';

import { initializeI18n } from './localization/i18n';
import TabLayout from '../app/(tabs)/_layout';

jest.mock('expo-router', () => ({
  Tabs: Object.assign(
    jest.fn(() => null),
    { Screen: () => null },
  ),
}));
jest.mock('react-native-safe-area-context', () => ({
  ...jest.requireActual<typeof import('react-native-safe-area-context')>(
    'react-native-safe-area-context',
  ),
  useSafeAreaInsets: jest.fn(),
}));
jest.mock('./theme', () => ({
  ...jest.requireActual<typeof import('./theme')>('./theme'),
  useTheme: () => ({
    theme: jest.requireActual<typeof import('./theme')>('./theme').createTheme('light'),
  }),
}));
{% if context.auth_enabled %}
const mockSignOut = { signInStopped: false, signOutFailed: false, signingOut: false };
jest.mock('./profile-menu', () => ({
  useProfileMenu: () => ({ profile: { label: 'Profile', initials: 'A' }, ...mockSignOut }),
}));
{% endif %}
beforeEach(async () => {
  await initializeI18n('en');
});

it.each([0, 36])('places tab scenes below the %s dp top inset', async (top) => {
  jest.mocked(useSafeAreaInsets).mockReturnValue({ top, bottom: 24, left: 0, right: 0 });
  await render(<TabLayout />);
  expect(jest.mocked(Tabs).mock.calls[0]?.[0]).toMatchObject({
    screenOptions: { sceneStyle: { paddingTop: top } },
  });
});

it('names the tabs in German', async () => {
  await initializeI18n('de');
  jest.mocked(Tabs).mockClear();
  jest.mocked(useSafeAreaInsets).mockReturnValue({ top: 0, bottom: 0, left: 0, right: 0 });
  await render(<TabLayout />);

  const screens = jest.mocked(Tabs).mock.calls[0]?.[0].children;
  expect(Children.toArray(screens)).toEqual(
    expect.arrayContaining([
      expect.objectContaining({ props: { name: 'index', options: { title: 'Heute' } } }),
      expect.objectContaining({
        props: { name: 'workspace', options: { title: 'Arbeitsbereich' } },
      }),
    ]),
  );
});
{% if context.auth_enabled %}
it('says on every tab that the sign-out runs or failed', async () => {
  jest.mocked(useSafeAreaInsets).mockReturnValue({ top: 0, bottom: 0, left: 0, right: 0 });
  mockSignOut.signingOut = true;
  const { rerender } = await render(<TabLayout />);
  expect(screen.getByText('Signing out…')).toBeOnTheScreen();

  Object.assign(mockSignOut, { signOutFailed: true, signingOut: false });
  await rerender(<TabLayout />);
  expect(screen.getByRole('alert')).toHaveTextContent('Could not sign out. Try again.');
  mockSignOut.signOutFailed = false;
});

it('says on every tab that a sign-in did not finish', async () => {
  jest.mocked(useSafeAreaInsets).mockReturnValue({ top: 0, bottom: 0, left: 0, right: 0 });
  mockSignOut.signInStopped = true;
  await render(<TabLayout />);
  expect(screen.getByRole('alert')).toHaveTextContent('Sign-in did not finish. Sign in again.');
  mockSignOut.signInStopped = false;
});
{% endif %}