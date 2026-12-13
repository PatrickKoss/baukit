{% raw %}import { act, fireEvent, render, renderHook, screen, waitFor } from '@testing-library/react-native';
import ProfileScreen from '../app/(tabs)/profile';
import { useAuth } from './auth';
import { defaultAppPreferences } from './app-preferences';
import { useProfileMenu } from './profile-menu';
import { initializeI18n } from './localization/i18n';

jest.mock('./auth', () => ({ useAuth: jest.fn() }));
jest.mock('./app-shell', () => ({ useAppPreferences: jest.fn() }));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

import { useAppPreferences } from './app-shell';

const resetPreferenceIdentity = jest.fn(() => Promise.resolve());
const signOut = jest.fn(() => Promise.resolve({ providerLogout: 'completed' } as const));
beforeEach(async () => {
  await initializeI18n('en');
  jest.clearAllMocks();
  jest.mocked(useAuth).mockReturnValue({
    providerLabel: 'local Keycloak',
    subject: 'subject-123',
    ready: true,
    sessionExpired: false,
    signIn: jest.fn(() => Promise.resolve(undefined)),
    signOut,
  });
  jest.mocked(useAppPreferences).mockReturnValue({
    analytics: undefined,
    consent: defaultAppPreferences.analyticsConsent,
    preferences: defaultAppPreferences,
    setConsent: jest.fn(() => Promise.resolve()),
    updatePreferences: jest.fn(() => Promise.resolve(defaultAppPreferences)),
    resetPreferenceIdentity,
  });
});

it('shows the profile identity and resets preferences before signing out', async () => {
  await render(<ProfileScreen />);
  expect(screen.getByText('Signed in as subject-123')).toBeOnTheScreen();
  await fireEvent.press(screen.getByRole('button', { name: 'Sign out' }));
  await waitFor(() => {
    expect(signOut).toHaveBeenCalledTimes(1);
  });
  expect(resetPreferenceIdentity).toHaveBeenCalledTimes(1);
  expect(resetPreferenceIdentity.mock.invocationCallOrder[0]).toBeLessThan(
    signOut.mock.invocationCallOrder[0] ?? 0,
  );
});

it('shows a preference reset failure and keeps the user signed in', async () => {
  resetPreferenceIdentity.mockRejectedValueOnce(new Error('disk I/O error'));
  await render(<ProfileScreen />);
  await fireEvent.press(screen.getByRole('button', { name: 'Sign out' }));
  expect(await screen.findByText('Could not sign out. Try again.')).toBeOnTheScreen();
  expect(screen.queryByText('disk I/O error')).toBeNull();
  expect(signOut).not.toHaveBeenCalled();
});

it('lists the profile and the settings before sign out', async () => {
  const { result } = await renderHook(() => useProfileMenu());
  expect(result.current.profile.menu?.map(({ label }) => label)).toEqual([
    'Profile',
    'App settings',
    'Sign out',
  ]);
  await act(() => {
    result.current.profile.menu?.at(-1)?.onSelect?.();
  });
  await waitFor(() => {
    expect(signOut).toHaveBeenCalledTimes(1);
  });
});

it('reports a failed sign-out from the menu', async () => {
  resetPreferenceIdentity.mockRejectedValueOnce(new Error('disk I/O error'));
  const { result } = await renderHook(() => useProfileMenu());
  await act(() => {
    result.current.profile.menu?.at(-1)?.onSelect?.();
  });
  await waitFor(() => {
    expect(result.current.signOutFailed).toBe(true);
  });
});

it('links to profile deletion', async () => {
  await render(<ProfileScreen />);
  expect(screen.getByRole('link', { name: 'Delete profile' })).toBeOnTheScreen();
});
{% endraw -%}
