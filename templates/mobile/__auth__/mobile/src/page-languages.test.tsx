import { act, render } from '@testing-library/react-native';
import { PersistenceIdentityMismatchError } from '@baukit/data-contracts';
import { CodedError } from '@baukit/type-guards';

import SignInScreen from '../app/(auth)/sign-in';
import TodayScreen from '../app/(tabs)/index';
import ProfileScreen from '../app/(tabs)/profile';
import type { ProductAuth } from './auth';
import { authFailure, signInFeedback } from './auth-feedback';
import { PRODUCT_NAME } from './product';
import { untranslated } from './test/untranslated';

type LocalState =
  | { readonly status: 'initializing' }
  | { readonly status: 'ready'; readonly partition: { readonly subject: string } }
  | {
      readonly status: 'blocked';
      readonly reason: 'initialization-failed' | 'identity-mismatch';
    };

const mockBlock = jest.fn(() => Promise.resolve());
let mockAuth: Partial<ProductAuth>;
let mockLocalState: LocalState;
jest.mock('expo-router', () => ({
  ...jest.requireActual<typeof import('expo-router')>('expo-router'),
  useFocusEffect: jest.fn(),
}));
jest.mock('./auth', () => ({
  authClient: { session: () => ({ accessToken: 'token' }) },
  useAuth: () => mockAuth,
}));
jest.mock('./api', () => ({ currentUser: jest.fn(), listItems: jest.fn() }));
jest.mock('./analytics', () => ({
  loadAnalytics: () => Promise.resolve({ identify: jest.fn() }),
}));
jest.mock('./app-shell', () => ({
  useAnalyticsConsent: () => ({ consent: 'unknown', setConsent: jest.fn() }),
  useAppPreferences: () => ({ resetPreferenceIdentity: jest.fn() }),
}));
jest.mock('./local-data', () => ({
  useAuthenticatedLocalData: () => ({
    state: mockLocalState,
    blockIdentityMismatch: mockBlock,
    retry: jest.fn(),
  }),
}));
jest.mock('react-native-safe-area-context', () => ({
  useSafeAreaInsets: () => ({ top: 0, bottom: 0, left: 0, right: 0 }),
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ mode: 'light', theme: theme.createTheme('light') }) };
});

import { currentUser, listItems } from './api';
import { confirmApiSession } from './api-session';

const NAMES = [PRODUCT_NAME, 'First item', 'item-1'];
const cancelled = signInFeedback({ status: 'cancelled', reason: 'cancel' });
const failed = authFailure(new Error('network down'));

const refusal = {
  reason: 'access_denied',
  entryAfterSignOut: 'login',
  signingOut: false,
  signOutFailed: true,
  signOutAndRestart: () => Promise.resolve(undefined),
} as const;

async function renderSettled(page: Parameters<typeof render>[0]) {
  const rendered = await render(page);
  await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
  return rendered;
}

beforeEach(async () => {
  mockAuth = {
    accessToken: 'token',
    subject: 'account-a',
    providerLabel: 'Keycloak',
    ready: true,
    sessionExpired: false,
  };
  mockLocalState = { status: 'ready', partition: { subject: 'profile-a' } };
  mockBlock.mockReset().mockResolvedValue(undefined);
  jest.mocked(currentUser).mockReset().mockResolvedValue({ id: 'profile-a', subject: 'account-a' });
  jest
    .mocked(listItems)
    .mockReset()
    .mockResolvedValue([{ id: 'item-1', name: 'First item' }]);
  await act(() => {
    confirmApiSession({ accessToken: 'token', profileId: 'profile-a' });
  });
});

it.each<[string, Partial<ProductAuth>]>([
  ['offers the sign-in', {}],
  ['is not ready', { ready: false }],
  ['finishes a sign-in', { ready: false, finishingSignIn: true }],
  ['tells about a cancelled sign-in', cancelled === undefined ? {} : { announcement: cancelled }],
  ['tells about a failed sign-in', { error: failed, signInStopped: true }],
  ['tells about a refused sign-in', { signInRefusal: refusal }],
  ['waits for the server', { ready: false, sessionUnavailable: true }],
])('translates the sign-in page when it %s', async (_when, auth) => {
  mockAuth = { ...mockAuth, ...auth };
  expect(await untranslated(() => renderSettled(<SignInScreen />), NAMES)).toEqual([]);
});

it.each<[string, () => void]>([
  ['shows items', () => undefined],
  ['has no items', () => jest.mocked(listItems).mockResolvedValue([])],
  ['loads', () => jest.mocked(listItems).mockReturnValue(new Promise(() => undefined))],
  [
    'opens the local data',
    () => {
      mockLocalState = { status: 'initializing' };
    },
  ],
  [
    'tells about local data that did not open',
    () => {
      mockLocalState = { status: 'blocked', reason: 'initialization-failed' };
    },
  ],
  [
    'tells about local data of another account',
    () => {
      mockLocalState = { status: 'blocked', reason: 'identity-mismatch' };
    },
  ],
  ['could not load', () => jest.mocked(listItems).mockRejectedValue(new Error('offline'))],
  [
    'stopped for another account',
    () => jest.mocked(listItems).mockRejectedValue(new CodedError('account_changed')),
  ],
  [
    'got the data of another account',
    () => jest.mocked(listItems).mockRejectedValue(new PersistenceIdentityMismatchError()),
  ],
  [
    'could not close the local data',
    () => {
      jest.mocked(listItems).mockRejectedValue(new PersistenceIdentityMismatchError());
      mockBlock.mockRejectedValue(new Error('locked'));
    },
  ],
  [
    'tells about the sign-in',
    () => {
      mockAuth = { ...mockAuth, error: failed, ...(cancelled && { announcement: cancelled }) };
    },
  ],
])('translates the home page when it %s', async (_when, prepare) => {
  prepare();
  expect(await untranslated(() => renderSettled(<TodayScreen />), NAMES)).toEqual([]);
});

it('translates the profile page', async () => {
  mockAuth = { ...mockAuth, error: failed };
  expect(await untranslated(() => renderSettled(<ProfileScreen />), NAMES)).toEqual([]);
});
