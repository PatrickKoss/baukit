import { act, render, screen, waitFor } from '@testing-library/react-native';

import TodayScreen from '../app/(tabs)/index';
import type { AuthFailure } from './auth-feedback';
import { initializeI18n } from './localization/i18n';
import { PRODUCT_NAME } from './product';

let mockToken: string;
let mockAuthError: AuthFailure | undefined;
const mockBlock = jest.fn(() => Promise.resolve());
const mockIdentify = jest.fn();
const mockPartition = { subject: 'profile-a' };
jest.mock('expo-router', () => ({ useFocusEffect: jest.fn() }));
jest.mock('./auth', () => ({
  authClient: { session: () => ({ accessToken: mockToken }) },
  useAuth: () => ({
    accessToken: mockToken,
    subject: 'account-a',
    sessionExpired: false,
    error: mockAuthError,
  }),
}));
jest.mock('./api', () => ({ currentUser: jest.fn(), listItems: jest.fn() }));
jest.mock('./analytics', () => ({
  loadAnalytics: () => Promise.resolve({ identify: mockIdentify }),
}));
jest.mock('./app-shell', () => ({ useAnalyticsConsent: () => ({ consent: 'denied' }) }));
jest.mock('./local-data', () => ({
  useAuthenticatedLocalData: () => ({
    state: { status: 'ready', partition: mockPartition },
    blockIdentityMismatch: mockBlock,
    retry: jest.fn(),
  }),
}));
jest.mock('./settings/analytics-choice', () => ({ AnalyticsChoice: () => null }));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

import { currentUser, listItems } from './api';
import { confirmApiSession } from './api-session';

beforeEach(async () => {
  mockToken = 'token';
  mockAuthError = undefined;
  await initializeI18n('en');
  jest.mocked(currentUser).mockReset().mockResolvedValue({ id: 'profile-a', subject: 'account-a' });
  jest
    .mocked(listItems)
    .mockReset()
    .mockResolvedValue([{ id: 'item', name: 'First item' }]);
});

it('has the name of the product as its heading', async () => {
  await render(<TodayScreen />);
  expect(screen.getByRole('header', { name: PRODUCT_NAME })).toBeOnTheScreen();
});

it('keeps local data open while only the device knows the profile, and loads after the server confirmed it', async () => {
  await render(<TodayScreen />);
  await act(() => Promise.resolve());

  expect(mockBlock).not.toHaveBeenCalled();
  expect(mockIdentify).not.toHaveBeenCalled();
  expect(screen.queryByText('No items yet.')).toBeNull();

  await act(() => {
    confirmApiSession({ accessToken: 'token', profileId: 'profile-a' });
  });
  expect(await screen.findByText('First item')).toBeOnTheScreen();
  expect(mockIdentify).toHaveBeenCalledWith('profile-a');
});

it('keeps local data open when the token changes while the items load', async () => {
  confirmApiSession({ accessToken: 'token', profileId: 'profile-a' });
  jest.mocked(listItems).mockImplementationOnce(() => {
    mockToken = 'next-token';
    return Promise.resolve([]);
  });
  const { rerender } = await render(<TodayScreen />);
  await act(() => Promise.resolve());
  expect(mockBlock).not.toHaveBeenCalled();

  await act(() => {
    confirmApiSession({ accessToken: 'next-token', profileId: 'profile-a' });
  });
  await rerender(<TodayScreen />);
  expect(await screen.findByText('First item')).toBeOnTheScreen();
});

it('closes local data when the server names another profile', async () => {
  confirmApiSession({ accessToken: 'token', profileId: 'profile-a' });
  jest.mocked(currentUser).mockResolvedValue({ id: 'profile-b', subject: 'account-a' });
  await render(<TodayScreen />);
  await waitFor(() => {
    expect(mockBlock).toHaveBeenCalledWith('profile-a', expect.anything());
  });
});

it.each([
  ['en', 'Your session could not be renewed. Check your connection, or sign in again.'],
  ['de', 'Deine Sitzung wurde nicht verlängert. Prüfe deine Verbindung oder melde dich erneut an.'],
] as const)('says in %s that the session was not renewed', async (language, text) => {
  await initializeI18n(language);
  mockAuthError = { text: 'sessionNotRenewed' };
  await render(<TodayScreen />);
  expect(screen.getByText(text)).toBeOnTheScreen();
});
