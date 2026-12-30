import { useLayoutEffect, type PropsWithChildren, type ReactElement } from 'react';
import { View, type ViewStyle } from 'react-native';
import { render, screen } from '@testing-library/react-native';
import { SafeAreaInsetsContext, useSafeAreaInsets } from 'react-native-safe-area-context';

import TabLayout from '../app/(tabs)/_layout';
import RootLayout from '../app/_layout';
import { initializeI18n } from './localization/i18n';
import { createTheme } from './theme';

const INSET = 48;
const insets = { top: INSET, bottom: 24, left: 0, right: 0 };
const { medium } = createTheme('light').space;
let mockProfileError: Error | undefined;
let mockSignOutFailed = false;
const mockMounted = jest.fn();

function mockPage(testID: string) {
  return function Page(): ReactElement {
    useLayoutEffect(() => {
      mockMounted(testID);
    }, []);
    const style = { paddingTop: useSafeAreaInsets().top };
    return <View testID={testID} style={style} />;
  };
}

const MockTabBar = mockPage('tab bar');
function mockTabs({
  screenOptions,
}: {
  readonly screenOptions: { readonly sceneStyle: ViewStyle };
}): ReactElement {
  return (
    <>
      <View testID="scene" style={screenOptions.sceneStyle} />
      <MockTabBar />
    </>
  );
}

const MockPage = mockPage('page');
let mockHeaderShown = false;
function mockStack({
  screenLayout,
}: {
  readonly screenLayout: (page: object) => ReactElement;
}): ReactElement {
  const options = { headerShown: mockHeaderShown };
  return screenLayout({ route: { name: 'page' }, options, children: <MockPage /> });
}

jest.mock('expo-router', () => {
  const guard = { Protected: () => null, Screen: () => null };
  return {
    Stack: Object.assign(mockStack, guard),
    Tabs: Object.assign(mockTabs, guard),
  };
});
jest.mock('@baukit/navigation/expo-router', () => ({ useWebHistorySnapshot: jest.fn() }));
jest.mock('./api', () => ({ telemetry: { captureError: jest.fn() } }));
jest.mock('./app-shell', () => ({ AppShell: ({ children }: PropsWithChildren) => children }));
jest.mock('./auth', () => ({
  AuthProvider: ({ children }: PropsWithChildren) => children,
  useAuth: () => ({ ready: true, subject: 'subject' }),
}));
jest.mock('./consent', () => ({ useAccountConsent: jest.fn() }));
jest.mock('./local-data', () => ({
  AuthenticatedLocalDataProvider: ({ children }: PropsWithChildren) => children,
}));
jest.mock('./navigation-shell', () => ({ NavigationBar: () => null }));
jest.mock('./page-of-one-account', () => ({
  pageOfOneAccount: ({ children }: PropsWithChildren) => children,
}));
jest.mock('./profile-menu', () => ({
  useProfileMenu: () => ({
    profile: { label: 'Profile', initials: 'A' },
    signInStopped: false,
    signOutFailed: mockSignOutFailed,
    signingOut: false,
  }),
}));
jest.mock('./server-profile', () => ({
  useServerProfile: () => ({ error: mockProfileError, retry: jest.fn() }),
}));
jest.mock('./sign-in-return', () => ({
  useLinkForOneAccount: jest.fn(),
  useSignInReturn: jest.fn(),
}));
{% if context.pwa and not context.web %}jest.mock('./web-sign-in-return', () => ({ useWebSignInReturn: jest.fn() }));
{% endif %}jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

function Phone({ children }: PropsWithChildren): ReactElement {
  return <SafeAreaInsetsContext.Provider value={insets}>{children}</SafeAreaInsetsContext.Provider>;
}

beforeEach(async () => {
  await initializeI18n('en');
  mockHeaderShown = false;
  mockProfileError = undefined;
  mockSignOutFailed = false;
  mockMounted.mockClear();
});

it('starts the notice about the account below the top inset, and the page right below it', async () => {
  const { rerender } = await render(<RootLayout />, { wrapper: Phone });
  expect(screen.queryByTestId('profile-failure')).toBeNull();
  expect(screen.getByTestId('page')).toHaveStyle({ paddingTop: INSET });

  mockProfileError = new Error('offline');
  await rerender(<RootLayout />);

  expect(screen.getByTestId('profile-failure')).toHaveStyle({ paddingTop: INSET + medium });
  expect(screen.getByTestId('page')).toHaveStyle({ paddingTop: 0 });
  expect(mockMounted).toHaveBeenCalledTimes(1);
});

it('shows the notice about the account below the header of a page, which adds the top inset itself', async () => {
  mockHeaderShown = true;
  const { rerender } = await render(<RootLayout />, { wrapper: Phone });

  mockProfileError = new Error('offline');
  await rerender(<RootLayout />);

  expect(screen.getByTestId('profile-failure')).toHaveStyle({ paddingTop: medium });
  expect(screen.getByTestId('page')).toHaveStyle({ paddingTop: INSET });
  expect(mockMounted).toHaveBeenCalledTimes(1);
});

it('starts the notice about a failed sign-out below the top inset, and the tabs right below it', async () => {
  const { rerender } = await render(<TabLayout />, { wrapper: Phone });
  expect(screen.getByTestId('scene')).toHaveStyle({ paddingTop: INSET });
  expect(screen.getByTestId('tab bar')).toHaveStyle({ paddingTop: INSET });

  mockSignOutFailed = true;
  await rerender(<TabLayout />);

  expect(screen.getByRole('alert')).toHaveStyle({ paddingTop: INSET + medium });
  expect(screen.getByTestId('scene')).toHaveStyle({ paddingTop: 0 });
  expect(screen.getByTestId('tab bar')).toHaveStyle({ paddingTop: 0 });
  expect(mockMounted).toHaveBeenCalledTimes(1);
});
