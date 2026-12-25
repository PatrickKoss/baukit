import { fireEvent, render, screen } from '@testing-library/react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';

import SignInScreen from '../app/(auth)/sign-in';
import type { ProductAuth } from './auth';
import { initializeI18n } from './localization/i18n';

jest.mock('react-native-safe-area-context', () => ({
  useSafeAreaInsets: jest.fn(),
}));
let mockAuth: Partial<ProductAuth>;
jest.mock('./auth', () => ({ useAuth: () => mockAuth }));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return {
    ...theme,
    useTheme: () => ({ mode: 'light', theme: theme.createTheme('light') }),
  };
});

beforeEach(async () => {
  await initializeI18n('en');
  mockAuth = { ready: true, signIn: jest.fn() };
});

it.each([0, 36])('places the sign-in header below the %s dp top inset', async (top) => {
  jest.mocked(useSafeAreaInsets).mockReturnValue({ top, bottom: 24, left: 0, right: 0 });
  await render(<SignInScreen />);
  expect(screen.getByTestId('sign-in-screen')).toHaveStyle({
    paddingTop: top,
  });
});

it('shows and announces that a sign-in finishes', async () => {
  const insets = { top: 0, bottom: 0, left: 0, right: 0 };
  jest.mocked(useSafeAreaInsets).mockReturnValue(insets);
  mockAuth = { ready: false, finishingSignIn: true };
  await render(<SignInScreen />);

  expect(screen.getByText('Finishing sign-in…')).toHaveProp('accessibilityLiveRegion', 'polite');
});

it.each([
  ['en', 'Opening registration…'],
  ['de', 'Registrierung wird geöffnet…'],
] as const)('shows and announces in %s that the registration opens', async (language, text) => {
  await initializeI18n(language);
  const insets = { top: 0, bottom: 0, left: 0, right: 0 };
  jest.mocked(useSafeAreaInsets).mockReturnValue(insets);
  mockAuth = { ready: false, finishingSignIn: true, openingRegistration: true };
  await render(<SignInScreen />);

  expect(screen.getByText(text)).toHaveProp('accessibilityLiveRegion', 'polite');
  expect(screen.queryByText(/Finishing sign-in|wird abgeschlossen/u)).toBeNull();
});

it('says that a sign-in did not finish', async () => {
  const insets = { top: 0, bottom: 0, left: 0, right: 0 };
  jest.mocked(useSafeAreaInsets).mockReturnValue(insets);
  mockAuth = { ready: true, signInStopped: true };
  await render(<SignInScreen />);

  expect(screen.getByRole('alert')).toHaveTextContent('Sign-in did not finish. Sign in again.');
});

it.each([
  ['Try again', 'retrySession'],
  ['Sign in again', 'signIn'],
] as const)('keeps the account of an unconfirmed session and offers "%s"', async (label, call) => {
  const insets = { top: 0, bottom: 0, left: 0, right: 0 };
  jest.mocked(useSafeAreaInsets).mockReturnValue(insets);
  const calls = { retrySession: jest.fn(), signIn: jest.fn() };
  mockAuth = { ready: false, sessionUnavailable: true, providerLabel: 'Provider', ...calls };
  await render(<SignInScreen />);

  expect(screen.getByRole('alert')).toHaveTextContent(
    'The server cannot be reached. You stay signed in, and the app keeps trying by itself.',
  );
  expect(screen.queryByText('Preparing sign in...')).toBeNull();
  await fireEvent.press(screen.getByRole('button', { name: label }));
  expect(calls[call]).toHaveBeenCalledTimes(1);
});
