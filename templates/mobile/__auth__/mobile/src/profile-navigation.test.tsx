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
const signOut = jest.fn<ReturnType<ReturnType<typeof useAuth>['signOut']>, []>(() =>
  Promise.resolve({ providerLogout: 'completed' }),
);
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

it('shows the profile identity and resets preferences after signing out', async () => {
  await render(<ProfileScreen />);
  expect(screen.getByText('Signed in as subject-123')).toBeOnTheScreen();
  await fireEvent.press(screen.getByRole('button', { name: 'Sign out' }));
  await waitFor(() => {
    expect(signOut).toHaveBeenCalledTimes(1);
  });
  expect(resetPreferenceIdentity).toHaveBeenCalledTimes(1);
  expect(signOut.mock.invocationCallOrder[0]).toBeLessThan(
    resetPreferenceIdentity.mock.invocationCallOrder[0] ?? 0,
  );
});

it('says that the sign-out failed and keeps the preferences of the account', async () => {
  signOut.mockResolvedValueOnce(undefined);
  await render(<ProfileScreen />);
  await fireEvent.press(screen.getByRole('button', { name: 'Sign out' }));
  expect(await screen.findByText('Could not sign out. Try again.')).toBeOnTheScreen();
  expect(resetPreferenceIdentity).not.toHaveBeenCalled();
});

it.each([
  ['en', 'Sign out', 'Signing out…'],
  ['de', 'Abmelden', 'Du wirst abgemeldet…'],
] as const)(
  'shows a running sign-out and starts no second one (%s)',
  async (language, name, running) => {
    await initializeI18n(language);
    let finish: (value: { providerLogout: 'completed' }) => void = () => undefined;
    signOut.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    await render(<ProfileScreen />);

    await fireEvent.press(screen.getByRole('button', { name }));
    const button = screen.getByRole('button', { name: running });
    expect(button).toBeDisabled();
    await fireEvent.press(button);
    expect(signOut).toHaveBeenCalledTimes(1);

    await act(() => {
      finish({ providerLogout: 'completed' });
    });
    expect(screen.getByRole('button', { name })).toBeEnabled();
  },
);

it('offers the next account a sign-out while the one before still signs out', async () => {
  signOut.mockImplementationOnce(() => new Promise(() => undefined));
  const { result, rerender } = await renderHook(() => useProfileMenu());
  const pressSignOut = () =>
    act(() => {
      result.current.profile.menu?.at(-1)?.onSelect?.();
    });
  await pressSignOut();
  expect(result.current.signingOut).toBe(true);

  jest.mocked(useAuth).mockReturnValue({ ...useAuth(), subject: 'subject-456' });
  await rerender({});
  expect(result.current.signingOut).toBe(false);
  await pressSignOut();
  expect(signOut).toHaveBeenCalledTimes(2);
});

it('disables the menu entry while another screen signs out', async () => {
  jest.mocked(useAuth).mockReturnValue({ ...useAuth(), signingOut: true });
  const { result } = await renderHook(() => useProfileMenu());
  expect(result.current.signingOut).toBe(true);
  expect(result.current.profile.menu?.at(-1)).toMatchObject({
    label: 'Signing out…',
    disabled: true,
  });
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

it('still reports a failure after the account is signed out', async () => {
  let fail: (error: Error) => void = () => undefined;
  resetPreferenceIdentity.mockImplementationOnce(
    () =>
      new Promise((_resolve, reject) => {
        fail = reject;
      }),
  );
  const { result, rerender } = await renderHook(() => useProfileMenu());
  await act(() => {
    result.current.profile.menu?.at(-1)?.onSelect?.();
  });

  const { subject, ...signedOut } = useAuth();
  expect(subject).toBe('subject-123');
  jest.mocked(useAuth).mockReturnValue(signedOut);
  await rerender({});
  await act(() => {
    fail(new Error('disk I/O error'));
  });

  expect(result.current.signOutFailed).toBe(true);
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
