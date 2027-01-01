{% raw %}import type { PropsWithChildren } from 'react';
import { Platform, Text } from 'react-native';
import { act, fireEvent, screen } from '@testing-library/react-native';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

let mockAuth: ProductAuth;
const mockAuthListeners = new Set<() => void>();
jest.mock('./auth', () => ({
  AuthProvider: ({ children }: PropsWithChildren) => children,
  useAuth: () =>
    jest.requireActual<typeof import('react')>('react').useSyncExternalStore(
      (listener) => {
        mockAuthListeners.add(listener);
        return () => mockAuthListeners.delete(listener);
      },
      () => mockAuth,
    ),
}));
jest.mock('./api', () => ({
  currentUser: jest.fn(() => Promise.resolve({ id: 'profile', subject: 'subject-123' })),
  telemetry: { captureError: jest.fn() },
}));
jest.mock('./local-data', () => ({
  AuthenticatedLocalDataProvider: ({ children }: PropsWithChildren) => children,
  useAuthenticatedLocalData: () => ({
    state: { status: 'ready', partition: { subject: 'profile' } },
    erase: jest.fn(),
  }),
}));
jest.mock('./consent', () => ({ useAccountConsent: () => undefined }));
jest.mock('./app-shell', () => ({
  AppShell: ({ children }: PropsWithChildren) => children,
  useAppPreferences: () => ({ resetPreferenceIdentity: jest.fn() }),
}));
jest.mock('./delete-profile', () => ({
  createDeleteProfileClient: jest.fn(),
  deleteProfile: jest.fn(),
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

import RootLayout from '../app/_layout';
import AuthLayout from '../app/(auth)/_layout';
import TabLayout from '../app/(tabs)/_layout';
import ProfileScreen from '../app/(tabs)/profile';
import DeleteProfileRoute from '../app/delete-profile';
import { initializeI18n } from './localization/i18n';

const signedOut: ProductAuth = {
  providerLabel: 'local Keycloak',
  ready: true,
  sessionExpired: false,
  signIn: jest.fn(() => Promise.resolve(undefined)),
  signOut: jest.fn(() => Promise.resolve(undefined)),
};
const pressEvent = { nativeEvent: {}, preventDefault: jest.fn() };

function openApp(initialUrl: string) {
  return renderRouter(
    {
      _layout: RootLayout,
      '(auth)/_layout': AuthLayout,
      '(auth)/sign-in': () => <Text>Sign-in screen</Text>,
      '(tabs)/_layout': TabLayout,
      '(tabs)/index': () => <Text>Today screen</Text>,
      '(tabs)/workspace': () => <Text>Workspace screen</Text>,
      '(tabs)/profile': ProfileScreen,
      '(tabs)/settings': () => <Text>Settings screen</Text>,
{% endraw %}{% if context.backend %}      'settings/activity': () => null,
      'settings/permissions': () => null,
{% endif %}{% raw %}      'delete-profile': DeleteProfileRoute,
    },
    { initialUrl },
  );
}

beforeEach(async () => {
  jest.useFakeTimers();
  await initializeI18n('en');
  mockAuth = { ...signedOut, accessToken: 'token', subject: 'subject-123' };
});

afterEach(() => {
  jest.useRealTimers();
});

it('reaches account deletion through the profile menu', async () => {
  const platform = jest.replaceProperty(Platform, 'OS', 'android');
  await openApp('/');
  expect(await screen.findByText('Today screen')).toBeOnTheScreen();
  await fireEvent.press(screen.getByRole('button', { name: 'A, Profile' }));
  await fireEvent.press(await screen.findByRole('menuitem', { name: 'Profile' }), pressEvent);
  await fireEvent.press(await screen.findByRole('link', { name: 'Delete profile' }), pressEvent);
  expect(await screen.findByRole('button', { name: 'Continue to confirmation' })).toBeOnTheScreen();
  platform.restore();
});

it('offers sign-in to a signed-out visitor of the deletion link', async () => {
  mockAuth = signedOut;
  await openApp('/delete-profile');
  await fireEvent.press(
    await screen.findByRole('button', { name: 'Sign in to delete your account' }),
  );
  expect(await screen.findByText('Sign-in screen')).toBeOnTheScreen();
  expect(screen.queryByRole('button', { name: 'Continue to confirmation' })).toBeNull();
});

it.each([
  ['/delete-profile', 'Continue to confirmation', 'button'],
  ['/profile', 'Sign out', 'button'],
  ['//evil.example', 'Today screen', 'text'],
  ['https://evil.example', 'Today screen', 'text'],
  ['/%2Fevil.example', 'Today screen', 'text'],
  ['javascript:alert(1)', 'Today screen', 'text'],
])('after sign-in with returnTo=%s shows %s', async (returnTo, name, kind) => {
  mockAuth = signedOut;
  await openApp(`/sign-in?returnTo=${encodeURIComponent(returnTo)}`);
  expect(await screen.findByText('Sign-in screen')).toBeOnTheScreen();
  await act(() => {
    mockAuth = { ...signedOut, accessToken: 'token', subject: 'subject-123' };
    mockAuthListeners.forEach((listener) => {
      listener();
    });
  });
  const target =
    kind === 'button' ? await screen.findByRole('button', { name }) : await screen.findByText(name);
  expect(target).toBeOnTheScreen();
});
{% endraw -%}
