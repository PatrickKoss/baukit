import { act, render, screen } from '@testing-library/react-native';

import TodayScreen from '../app/(tabs)/index';
import { initializeI18n } from './localization/i18n';
import { textsWithoutFont } from './test/text-fonts';

jest.mock('./text-faces', () => ({
  textFaces:
    jest.requireActual<typeof import('./test/text-fonts')>('./test/text-fonts').TEST_TEXT_FACES,
}));
jest.mock('expo-router', () => ({
  ...jest.requireActual<typeof import('expo-router')>('expo-router'),
  useFocusEffect: jest.fn(),
}));
const mockAuth = {
  accessToken: 'token',
  subject: 'account-a',
  providerLabel: 'Keycloak',
  ready: true,
  sessionExpired: false,
};
const mockLocalData = {
  state: { status: 'ready', partition: { subject: 'profile-a' } },
  blockIdentityMismatch: jest.fn(() => Promise.resolve()),
  retry: jest.fn(),
};
jest.mock('./auth', () => ({
  authClient: { session: () => ({ accessToken: 'token' }) },
  useAuth: () => mockAuth,
}));
jest.mock('./api', () => ({
  currentUser: jest.fn(() => Promise.resolve({ id: 'profile-a', subject: 'account-a' })),
  listItems: jest.fn(() => Promise.resolve([{ id: 'item-1', name: 'First item' }])),
}));
jest.mock('./analytics', () => ({
  loadAnalytics: () => Promise.resolve({ identify: jest.fn() }),
}));
jest.mock('./app-shell', () => ({
  useAnalyticsConsent: () => ({ consent: 'unknown', setConsent: jest.fn() }),
  useAppPreferences: () => ({ resetPreferenceIdentity: jest.fn() }),
}));
jest.mock('./local-data', () => ({
  useAuthenticatedLocalData: () => mockLocalData,
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ mode: 'light', theme: theme.createTheme('light') }) };
});

import { confirmApiSession } from './api-session';

it('applies textFaces to every text on the start page', async () => {
  await initializeI18n('en');
  await act(() => {
    confirmApiSession({ accessToken: 'token', profileId: 'profile-a' });
  });
  await render(<TodayScreen />);
  await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
  expect(textsWithoutFont(screen.toJSON())).toEqual([]);
});
