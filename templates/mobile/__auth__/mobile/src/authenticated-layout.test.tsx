import type { PropsWithChildren, ReactElement } from 'react';
import type { PersistenceSession } from '@baukit/data-contracts/react';
import { NetworkError } from '@baukit/api-runtime';
import { fakeAccessToken } from '@baukit/api-runtime/testing';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react-native';
import type { ProductAuth } from './auth';

let mockAuth: ProductAuth;
const mockProvider = jest.fn(({ children }: PropsWithChildren<PersistenceSession>) => children);
const mockAppShell = jest.fn(
  ({
    children,
  }: PropsWithChildren<{
    readonly preferenceSubjectId?: string | null;
  }>) => children,
);
jest.mock('react-native-safe-area-context', () => ({
  ...jest.requireActual<typeof import('react-native-safe-area-context')>(
    'react-native-safe-area-context',
  ),
  useSafeAreaInsets: () => ({ top: 0, bottom: 0, left: 0, right: 0 }),
}));
jest.mock('./auth', () => ({
  AuthProvider: ({ children }: PropsWithChildren) => children,
  useAuth: () => mockAuth,
}));
const mockStorage = new Map<string, string>();
jest.mock('./auth-storage', () => ({
  authStorage: {
    get: (key: string) => Promise.resolve(mockStorage.get(key) ?? null),
    set: (key: string, value: string) => Promise.resolve(void mockStorage.set(key, value)),
    delete: (key: string) => Promise.resolve(void mockStorage.delete(key)),
  },
}));
jest.mock('./api', () => ({ currentUser: jest.fn(), telemetry: { captureError: jest.fn() } }));
jest.mock('./local-data', () => ({
  AuthenticatedLocalDataProvider: (props: Parameters<typeof mockProvider>[0]) =>
    mockProvider(props),
}));
const mockConsent = jest.fn();
jest.mock('./consent', () => ({
  useAccountConsent: (...args: readonly unknown[]): unknown => mockConsent(...args),
}));
jest.mock('./app-shell', () => ({
  AppShell: (props: Parameters<typeof mockAppShell>[0]) => mockAppShell(props),
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});
jest.mock('./sign-in-return', () => ({
  useLinkForOneAccount: jest.fn(),
  useSignInReturn: jest.fn(),
}));
{% if context.pwa and not context.web %}jest.mock('./web-sign-in-return', () => ({ useWebSignInReturn: jest.fn() }));
{% endif %}jest.mock('@baukit/navigation/expo-router', () => ({
  ...jest.requireActual<typeof import('@baukit/navigation/expo-router')>(
    '@baukit/navigation/expo-router',
  ),
  useWebHistorySnapshot: jest.fn(),
}));
jest.mock('./page-of-one-account', () => ({
  pageOfOneAccount: ({ children }: PropsWithChildren) => children,
}));
jest.mock('expo-router', () => ({
  Stack: Object.assign(
    (props: { readonly screenLayout: (page: object) => ReactElement }) =>
      props.screenLayout({ options: { headerShown: false }, children: null }),
    {
      Protected: ({ children }: PropsWithChildren) => children,
      Screen: () => null,
    },
  ),
}));

import RootLayout from '../app/_layout';
import { currentUser, type CurrentUser } from './api';
import { initializeI18n } from './localization/i18n';

beforeEach(() => {
  mockStorage.clear();
  mockAuth = {
    providerLabel: 'local Keycloak',
    accessToken: 'token',
    subject: 'same-subject',
    ready: true,
    sessionExpired: false,
    signIn: jest.fn(() => Promise.resolve(undefined)),
    signOut: jest.fn(() => Promise.resolve(undefined)),
  };
});

it('waits for the server profile before selecting local data and preferences', async () => {
  let confirm: ((profile: CurrentUser) => void) | undefined;
  jest.mocked(currentUser).mockReturnValueOnce(
    new Promise((resolve) => {
      confirm = resolve;
    }),
  );
  await render(<RootLayout />);
  expect(mockProvider).toHaveBeenLastCalledWith(expect.objectContaining({ profileId: undefined }));
  expect(mockAppShell).toHaveBeenLastCalledWith(
    expect.objectContaining({ preferenceSubjectId: null }),
  );

  await act(() => {
    confirm?.({ id: 'server-profile', subject: 'same-subject' });
  });

  expect(mockProvider).toHaveBeenLastCalledWith(
    expect.objectContaining({ profileId: 'server-profile' }),
  );
  expect(mockAppShell).toHaveBeenLastCalledWith(
    expect.objectContaining({ preferenceSubjectId: 'server-profile' }),
  );
});

it('opens the local data of a signed-in person on a start without network', async () => {
  await initializeI18n('en');
  jest.mocked(currentUser).mockResolvedValueOnce({ id: 'profile', subject: 'same-subject' });
  const online = await render(<RootLayout />);
  await waitFor(() => {
    expect(mockProvider).toHaveBeenLastCalledWith(
      expect.objectContaining({ profileId: 'profile' }),
    );
  });
  await online.unmount();

  jest.mocked(currentUser).mockRejectedValueOnce(new NetworkError('offline', 'request', undefined));
  await render(<RootLayout />);

  await waitFor(() => {
    expect(mockProvider).toHaveBeenLastCalledWith(
      expect.objectContaining({ profileId: 'profile' }),
    );
  });
  expect(mockAppShell).toHaveBeenLastCalledWith(
    expect.objectContaining({ preferenceSubjectId: 'profile' }),
  );
  expect(mockConsent).toHaveBeenLastCalledWith(true, undefined, true);
});

it('says that the account did not load and loads it again on request', async () => {
  await initializeI18n('en');
  jest.mocked(currentUser).mockRejectedValueOnce(new Error('upstream detail'));
  await render(<RootLayout />);

  expect(
    await screen.findByText('Could not load your account. You are still signed in.'),
  ).toBeTruthy();
  expect(screen.queryByText(/upstream detail/u)).toBeNull();
  expect(mockConsent).toHaveBeenLastCalledWith(true, undefined, true);

  jest.mocked(currentUser).mockResolvedValueOnce({ id: 'late', subject: 'same-subject' });
  await fireEvent.press(screen.getByRole('button', { name: 'Try again' }));
  await waitFor(() => {
    expect(mockProvider).toHaveBeenLastCalledWith(expect.objectContaining({ profileId: 'late' }));
  });
  expect(screen.queryByText('Could not load your account. You are still signed in.')).toBeNull();
  expect(currentUser).toHaveBeenLastCalledWith({ passNetworkHold: true });
});

it('selects a new profile after re-onboarding with the same auth subject', async () => {
  jest.mocked(currentUser).mockResolvedValueOnce({ id: 'old-profile', subject: 'same-subject' });
  const rendered = await render(<RootLayout />);
  await waitFor(() => {
    expect(mockProvider).toHaveBeenLastCalledWith(
      expect.objectContaining({ profileId: 'old-profile' }),
    );
  });
  await rendered.unmount();
  mockAuth = { ...mockAuth, accessToken: 'fresh-token' };
  jest.mocked(currentUser).mockResolvedValueOnce({ id: 'new-profile', subject: 'same-subject' });
  await render(<RootLayout />);
  await waitFor(() => {
    expect(mockProvider).toHaveBeenLastCalledWith(
      expect.objectContaining({ profileId: 'new-profile' }),
    );
  });
});

it('names the account of the token next to the confirmed profile', async () => {
  const accessToken = fakeAccessToken({
    iss: 'https://id.example.test',
    sub: 'same-subject',
    iat: 1_000,
  });
  mockAuth = { ...mockAuth, accessToken };
  jest.mocked(currentUser).mockResolvedValueOnce({ id: 'profile', subject: 'same-subject' });
  await render(<RootLayout />);
  await waitFor(() => {
    expect(mockProvider.mock.lastCall?.[0]).toMatchObject({
      profileId: 'profile',
      account: { subject: 'same-subject', tokenIssuedAt: 1_000 },
    });
  });
});

it('passes profile_erased through the auth layout after the tokens are cleared', async () => {
  jest.mocked(currentUser).mockResolvedValueOnce({ id: 'profile', subject: 'same-subject' });
  const rendered = await render(<RootLayout />);
  mockAuth = {
    providerLabel: 'local Keycloak',
    ready: true,
    sessionExpired: true,
    sessionExpiredReason: 'profile_erased',
    erased: { profileId: 'profile' },
    signIn: mockAuth.signIn,
    signOut: mockAuth.signOut,
  };
  await rendered.rerender(<RootLayout />);
  expect(mockProvider).toHaveBeenLastCalledWith(
    expect.objectContaining({
      profileId: undefined,
      sessionExpiredReason: 'profile_erased',
      erased: { profileId: 'profile' },
    }),
  );
});
