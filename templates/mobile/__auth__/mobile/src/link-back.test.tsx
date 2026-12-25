import type { ComponentType, PropsWithChildren } from 'react';
import { BackHandler, Linking, Platform, Text } from 'react-native';
import { act, screen } from '@testing-library/react-native';
import { useGlobalSearchParams, usePathname } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

type Session = Pick<ProductAuth, 'accessToken' | 'ready' | 'subject'>;

interface AppState {
  readonly session: Session;
  readonly localDataIsOpen: boolean;
  readonly tabsWait: boolean;
}

const RESTORING: Session = { ready: false };
const SIGNED_OUT: Session = { ready: true };
const SIGNED_IN: Session = { ready: true, accessToken: 'token', subject: 'subject' };

let mockApp: AppState = { session: { ready: false }, localDataIsOpen: false, tabsWait: false };
let mockLink: string | null = null;
const mockListeners = new Set<() => void>();
function mockUse<Value>(read: () => Value): Value {
  return jest.requireActual<typeof import('react')>('react').useSyncExternalStore((listener) => {
    mockListeners.add(listener);
    return () => mockListeners.delete(listener);
  }, read);
}

jest.mock('expo-linking', () => ({
  ...jest.requireActual<typeof import('expo-linking')>('expo-linking'),
  createURL: (path: string) =>
    `${jest.requireActual<typeof import('./product')>('./product').PRODUCT_NAME}://${path}`,
  getLinkingURL: () => mockLink,
  addEventListener: () => ({ remove: () => undefined }),
}));
jest.mock('./auth', () => ({
  AuthProvider: ({ children }: PropsWithChildren) => children,
  useAuth: () => mockUse(() => mockApp.session),
}));
jest.mock('./api', () => ({
  currentUser: () => new Promise(() => undefined),
  telemetry: { captureError: jest.fn() },
}));
jest.mock('./consent', () => ({ useAccountConsent: jest.fn() }));
jest.mock('./local-data', () => ({
  AuthenticatedLocalDataProvider: ({ children }: PropsWithChildren) => children,
}));
jest.mock('./app-shell', () => ({
  AppShell: ({ children }: PropsWithChildren) => children,
  useAppPreferences: () => ({ resetPreferenceIdentity: jest.fn() }),
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

import RootLayout from '../app/_layout';
import * as nativeIntent from '../app/+native-intent';
import SignInLayout from '../app/(auth)/_layout';
import TabLayout from '../app/(tabs)/_layout';
import * as workspace from '../app/(tabs)/workspace/_layout';
import { initializeI18n } from './localization/i18n';
import { PRODUCT_NAME } from './product';

const IN_TIME_MS = 20;
/** Expo Router waits 150 ms for the link that starts the app. */
const LATE_MS = 400;
const STEP_MS = 10;

const Path = () => <Text testID="path">{usePathname()}</Text>;
const Query = () => <Text testID="query">{JSON.stringify(useGlobalSearchParams())}</Text>;
const Page = () => (
  <>
    <Path />
    <Query />
  </>
);
const tabsAreOpen = () => !mockApp.tabsWait || mockApp.localDataIsOpen;
/** An app may show its tabs only once the local data of the account is there. */
const Sections = () => (mockUse(tabsAreOpen) ? <TabLayout /> : null);

const app: Record<string, ComponentType | (object & { readonly default: ComponentType })> = {
  _layout: RootLayout,
  '(auth)/_layout': SignInLayout,
  '(auth)/sign-in': Page,
  '(tabs)/_layout': Sections,
  '(tabs)/index': Page,
  '(tabs)/profile': Page,
  '(tabs)/settings': Page,
  '(tabs)/workspace/_layout': workspace,
  '(tabs)/workspace/items': Page,
  '(tabs)/workspace/privacy': Page,
  'delete-profile': Page,
};

async function pass(milliseconds: number): Promise<void> {
  for (let passed = 0; passed < milliseconds; passed += STEP_MS) {
    await act(async () => {
      await jest.advanceTimersByTimeAsync(STEP_MS);
    });
  }
}

async function change(next: Partial<AppState>): Promise<void> {
  await act(() => {
    mockApp = { ...mockApp, ...next };
    for (const listener of mockListeners) listener();
  });
  await pass(STEP_MS);
}

let router: ReturnType<typeof renderRouter>;

async function startApp(path: string, answerMs: number): Promise<void> {
  const link = `${PRODUCT_NAME}:/${path}`;
  mockLink = link;
  jest.spyOn(Linking, 'getInitialURL').mockImplementation(
    () =>
      new Promise((resolve) => {
        setTimeout(() => {
          resolve(link);
        }, answerMs);
      }),
  );
  router = renderRouter({ ...app, '+native-intent': nativeIntent }, { initialUrl: null });
  await router;
  await pass(200);
}

type BackListener = Parameters<typeof BackHandler.addEventListener>[1];

/** Stands in for the Back button of Android. The newest listener decides first. */
function installBackButton(): () => Promise<boolean> {
  const event = { type: 'hardwareBackPress', timeStamp: 0 };
  const listeners = new Set<BackListener>();
  jest.spyOn(BackHandler, 'addEventListener').mockImplementation((_event, listener) => {
    listeners.add(listener);
    return { remove: () => listeners.delete(listener) };
  });
  return async () => {
    let handled = false;
    await act(() => {
      handled = [...listeners].reverse().some((listener) => listener(event) === true);
    });
    return handled;
  };
}

let pressBack: () => Promise<boolean>;

/** The screens that Back shows until it closes the app. */
async function backPath(): Promise<string[]> {
  const shown: string[] = [];
  while (shown.length < 5 && (await pressBack())) {
    shown.push(String(screen.getByTestId('path').props['children']));
  }
  return shown;
}

const WAYS: Readonly<Record<string, (path: string) => Promise<void>>> = {
  'the app restores the session late': async (path) => {
    await startApp(path, IN_TIME_MS);
    await change({ session: SIGNED_IN });
  },
  'somebody signs in': async (path) => {
    await startApp(path, IN_TIME_MS);
    await change({ session: SIGNED_OUT });
    await change({ session: SIGNED_IN });
  },
  'Android names the link after the session': async (path) => {
    await startApp(path, LATE_MS);
    await change({ session: SIGNED_IN });
    await pass(LATE_MS);
  },
  'Android names the link before the session': async (path) => {
    await startApp(path, LATE_MS);
    await pass(LATE_MS);
    await change({ session: SIGNED_IN });
  },
};

beforeEach(async () => {
  jest.replaceProperty(Platform, 'OS', 'ios');
  nativeIntent.redirectSystemPath({ path: '/', initial: true });
  jest.replaceProperty(Platform, 'OS', 'android');
  mockApp = { session: RESTORING, localDataIsOpen: false, tabsWait: false };
  pressBack = installBackButton();
  await initializeI18n('en');
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe.each([
  { tabs: 'with the session', tabsWait: false },
  { tabs: 'after the local data', tabsWait: true },
])('when the tabs open $tabs', ({ tabsWait }) => {
  describe.each(Object.entries(WAYS))('a link that opens when %s', (_when, open) => {
    it.each([
      { link: '/workspace/privacy', back: ['/workspace/items'] },
      { link: '/workspace/privacy?code=one', back: ['/workspace/items'] },
      { link: '/workspace/items', back: [] },
      { link: '/settings', back: [] },
      { link: '/profile?code=one', back: [] },
      { link: '/delete-profile?code=one', back: [] },
    ])('$link goes back to $back', async ({ link, back }) => {
      mockApp = { ...mockApp, tabsWait };
      await open(link);
      await change({ localDataIsOpen: true });
      const [path = '', query] = link.split('?');
      expect(screen.getByTestId('path')).toHaveTextContent(path);
      expect(router.getPathnameWithParams()).toBe(link);
      expect(screen.getByTestId('query')).toHaveTextContent(
        query === undefined ? '{}' : '{"code":"one"}',
      );
      expect(await backPath()).toEqual(back);
    });
  });
});
