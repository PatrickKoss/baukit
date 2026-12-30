import { fireEvent, render, screen } from '@testing-library/react-native';

import TodayScreen from '../app/(tabs)/index';
import { initializeI18n } from './localization/i18n';

let mockReason: string;
const mockRetry = jest.fn();
jest.mock('expo-router', () => ({ useFocusEffect: jest.fn() }));
jest.mock('./auth', () => ({
  useAuth: () => ({ accessToken: 'token', subject: 'subject-123', sessionExpired: false }),
}));
jest.mock('./api', () => ({ currentUser: jest.fn(), listItems: jest.fn() }));
jest.mock('./analytics', () => ({ loadAnalytics: jest.fn() }));
jest.mock('./app-shell', () => ({ useAnalyticsConsent: () => ({ consent: 'denied' }) }));
jest.mock('./local-data', () => ({
  useAuthenticatedLocalData: () => ({
    state: { status: 'blocked', reason: mockReason, error: new Error('locked') },
    retry: mockRetry,
  }),
}));
jest.mock('./settings/analytics-choice', () => ({ AnalyticsChoice: () => null }));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

beforeEach(async () => {
  mockRetry.mockClear();
  await initializeI18n('en');
});

it.each(['initialization-failed', 'unfinished-erasure-failed'])(
  'opens local data again on request after %s',
  async (reason) => {
    mockReason = reason;
    await render(<TodayScreen />);
    expect(screen.getByText('Could not open your local data.')).toBeOnTheScreen();

    await fireEvent.press(screen.getByRole('button', { name: 'Try again' }));

    expect(mockRetry).toHaveBeenCalledTimes(1);
  },
);

it.each(['identity-mismatch', 'account-erasure-failed'])(
  'offers no retry after %s',
  async (reason) => {
    mockReason = reason;
    await render(<TodayScreen />);

    expect(screen.getByText(/Local data is blocked/u)).toBeOnTheScreen();
    expect(screen.queryByRole('button', { name: 'Try again' })).toBeNull();
  },
);
