{% if context.pwa and not context.web %}import type { ReactElement } from 'react';
import { Platform, Text } from 'react-native';
import { fireEvent, screen } from '@testing-library/react-native';
import { Slot } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

const mockSignIn = jest.fn<ReturnType<ProductAuth['signIn']>, []>();
jest.mock('./auth', () => ({
  useAuth: () => ({ ready: true, providerLabel: 'the provider', signIn: mockSignIn }),
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ mode: 'light', theme: theme.createTheme('light') }) };
});

import SignInScreen from '../app/(auth)/sign-in';
import { initializeI18n } from './localization/i18n';
import { useSignInReturn } from './sign-in-return';

const stored = new Map<string, string>();
const originalStorage = Object.getOwnPropertyDescriptor(window, 'sessionStorage');
const originalLocation = Object.getOwnPropertyDescriptor(window, 'location');

function loadPage(initialUrl: string, signedIn: boolean) {
  function Layout(): ReactElement {
    useSignInReturn(signedIn, true);
    return <Slot />;
  }
  return renderRouter(
    {
      _layout: Layout,
      index: () => <Text>Start screen</Text>,
      'sign-in': SignInScreen,
      'delete-profile': () => <Text>Delete profile screen</Text>,
    },
    { initialUrl },
  );
}

async function startSignIn(url: string): Promise<void> {
  const page = await loadPage(url, false);
  await fireEvent.press(await screen.findByRole('button', { name: 'Sign in with the provider' }));
  await page.unmount();
}

beforeEach(async () => {
  await initializeI18n('en');
  stored.clear();
  mockSignIn.mockResolvedValue({ status: 'redirecting' });
  jest.replaceProperty(Platform, 'OS', 'web');
  Object.defineProperty(window, 'location', { configurable: true, value: { search: '' } });
  Object.defineProperty(window, 'sessionStorage', {
    configurable: true,
    value: {
      getItem: (key: string) => stored.get(key) ?? null,
      setItem: (key: string, value: string) => stored.set(key, value),
      removeItem: (key: string) => stored.delete(key),
    },
  });
});

afterEach(() => {
  jest.restoreAllMocks();
  if (originalStorage === undefined) Reflect.deleteProperty(window, 'sessionStorage');
  else Object.defineProperty(window, 'sessionStorage', originalStorage);
  if (originalLocation === undefined) Reflect.deleteProperty(window, 'location');
  else Object.defineProperty(window, 'location', originalLocation);
});

it('opens the requested screen after the page load that ends a started login', async () => {
  await startSignIn('/sign-in?returnTo=%2Fdelete-profile');
  await loadPage('/', true);
  expect(await screen.findByText('Delete profile screen')).toBeOnTheScreen();
  expect(stored.size).toBe(0);
});

it.each(['/sign-in', '/sign-in?returnTo=https%3A%2F%2Fevil.example'])(
  'opens the start screen after a login from %s, also when an earlier one was abandoned',
  async (url) => {
    await startSignIn('/sign-in?returnTo=%2Fdelete-profile');
    await startSignIn(url);
    await loadPage('/', true);
    expect(await screen.findByText('Start screen')).toBeOnTheScreen();
  },
);
{% endif %}