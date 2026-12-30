import { useEffect, type ComponentType, type PropsWithChildren } from 'react';
import { BackHandler, Linking, Platform, Text } from 'react-native';
import { act, screen } from '@testing-library/react-native';
import { useGlobalSearchParams, useNavigationContainerRef } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

type Session = Pick<ProductAuth, 'accessToken' | 'ready' | 'subject'>;

interface AppState {
  readonly session: Session;
  readonly localDataIsOpen: boolean;
  readonly tabsAreOpen: boolean;
  readonly sectionIsOpen: boolean;
}

const RESTORING: Session = { ready: false };
const SIGNED_OUT: Session = { ready: true };
const SIGNED_IN: Session = {
  ready: true,
  accessToken: 'token',
  subject: 'subject',
};
const RENEWED: Session = { ...SIGNED_IN, accessToken: 'renewed token' };
const ALL_OPEN = {
  localDataIsOpen: true,
  tabsAreOpen: true,
  sectionIsOpen: true,
};

type ScheduleUpdate = typeof import('expo-router/build/react-navigation/core/useScheduleUpdate');
type NavigationProvider =
  typeof import('expo-router/build/react-navigation/core/NavigationProvider');

let mockApp: AppState = { ...ALL_OPEN, session: RESTORING };
let mockLink: string | null = null;
const mockLinkListeners = new Set<(event: { url: string }) => void>();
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
  addEventListener: (_type: 'url', listener: (event: { url: string }) => void) => {
    mockLinkListeners.add(listener);
    return { remove: () => mockLinkListeners.delete(listener) };
  },
}));
let mockSectionWritesAreLost = false;
let mockLostWrites = 0;
/** Tabs that mount late store the state they drew first, without the pages of the section. */
jest.mock('expo-router/build/react-navigation/core/useScheduleUpdate', () => {
  const { useScheduleUpdate } = jest.requireActual<ScheduleUpdate>(
    'expo-router/build/react-navigation/core/useScheduleUpdate',
  );
  const { NavigationRouteContext } = jest.requireActual<NavigationProvider>(
    'expo-router/build/react-navigation/core/NavigationProvider',
  );
  const { use } = jest.requireActual<typeof import('react')>('react');
  return {
    useScheduleUpdate: (write: () => void) => {
      const isSection = use(NavigationRouteContext)?.name === 'workspace';
      useScheduleUpdate(() => {
        if (isSection && mockSectionWritesAreLost) mockLostWrites += 1;
        else write();
      });
    },
  };
});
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
  AuthenticatedLocalDataProvider: ({ children }: PropsWithChildren) =>
    mockUse(() => mockApp.localDataIsOpen || mockApp.session.accessToken === undefined)
      ? children
      : null,
}));
jest.mock('./app-shell', () => ({
  AppShell: ({ children }: PropsWithChildren) => children,
  useAppPreferences: () => ({ resetPreferenceIdentity: jest.fn() }),
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

jest.mock('./routes', () => {
  const routes = jest.requireActual<typeof import('./routes')>('./routes');
  const navigation = jest.requireActual<typeof import('@baukit/navigation')>('@baukit/navigation');
  const isRecord = navigation.createRouteGuard(['/workspace/record/[id]']);
  return {
    ...routes,
    parseAppRoute: (value: unknown) => routes.parseAppRoute(value) ?? isRecord(value),
  };
});

import RootLayout from '../app/_layout';
import * as nativeIntent from '../app/+native-intent';
import SignInLayout from '../app/(auth)/_layout';
import TabLayout from '../app/(tabs)/_layout';
import * as workspace from '../app/(tabs)/workspace/_layout';
import { initializeI18n } from './localization/i18n';
import { OIDC_REDIRECT_PATH, PRODUCT_NAME } from './product';

const IN_TIME_MS = 20;
/** Expo Router waits 150 ms for the link that starts the app. */
const LATE_MS = 400;
const STEP_MS = 10;
const TOKEN_REQUEST_MS = 1200;
const LOADING_MS = 1000;

const Query = () => {
  const { id, code } = useGlobalSearchParams();
  return <Text testID="query">{JSON.stringify({ id, code })}</Text>;
};
/** The name is fixed, so it says which page is on the screen and not what the router reports. */
const page = (name: string) =>
  function Page() {
    return (
      <>
        <Text testID="page">{name}</Text>
        <Query />
      </>
    );
  };

type Container = ReturnType<typeof useNavigationContainerRef>;
let container: Container;
const Root = () => {
  const current = useNavigationContainerRef();
  useEffect(() => {
    container = current;
  }, [current]);
  return <RootLayout />;
};
const Tabs = () => (mockUse(() => mockApp.tabsAreOpen) ? <TabLayout /> : <Text>Loading</Text>);
const SectionLayout = workspace.default;
const Section = () =>
  mockUse(() => mockApp.sectionIsOpen) ? <SectionLayout /> : <Text>Loading</Text>;

const app: Record<string, ComponentType | (object & { readonly default: ComponentType })> = {
  _layout: Root,
  '(auth)/_layout': SignInLayout,
  '(auth)/sign-in': page('sign-in'),
  '(tabs)/_layout': Tabs,
  '(tabs)/index': page('index'),
  '(tabs)/profile': page('profile'),
  '(tabs)/settings': page('settings'),
  '(tabs)/workspace/_layout': { ...workspace, default: Section },
  '(tabs)/workspace/items': page('items'),
  '(tabs)/workspace/privacy': page('privacy'),
  '(tabs)/workspace/record/[id]': page('record/[id]'),
  'delete-profile': page('delete-profile'),
{% if context.backend %}  'settings/activity': page('settings/activity'),
  'settings/permissions': page('settings/permissions'),
{% endif %}};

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

async function receiveLink(path: string): Promise<void> {
  await act(() => {
    for (const listener of mockLinkListeners) listener({ url: `${PRODUCT_NAME}:/${path}` });
  });
  await pass(STEP_MS);
}

/** Android sends the answer of the sign-in as a link. */
const answerSignIn = () => receiveLink(`/${OIDC_REDIRECT_PATH}?code=code&state=state`);

type State = NonNullable<ReturnType<Container['getRootState']>>;

function openRoute(state: State | State['routes'][number]['state']): string | undefined {
  const route = state?.routes[state.index ?? state.routes.length - 1];
  return route?.state === undefined ? route?.name : openRoute(route.state);
}

/** The one page on the screen. The navigation has to be on the same page. */
function shownPage(): string {
  const shown = screen.getAllByTestId('page').map((element) => String(element.props['children']));
  expect(shown).toEqual([openRoute(container.getRootState())]);
  return shown.join();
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

/** The pages that Back shows until it closes the app. */
async function backPath(): Promise<string[]> {
  const shown: string[] = [];
  while (shown.length < 5 && (await pressBack())) {
    shown.push(shownPage());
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
  'the answer of the sign-in comes before the session': async (path) => {
    await startApp(path, IN_TIME_MS);
    await change({ session: SIGNED_OUT });
    await answerSignIn();
    await pass(TOKEN_REQUEST_MS);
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
  mockApp = { ...ALL_OPEN, session: RESTORING };
  mockSectionWritesAreLost = false;
  mockLostWrites = 0;
  pressBack = installBackButton();
  await initializeI18n('en');
});

afterEach(() => {
  jest.restoreAllMocks();
});

type Gates = Partial<Omit<AppState, 'session'>>;

/** What is still closed when the session comes, and then what opens after it. */
const LAYOUTS: Readonly<Record<string, readonly Gates[]>> = {
  'at once': [],
  'after the local data': [{ localDataIsOpen: false }, { localDataIsOpen: true }],
  'after a loading text in the layout of the tabs': [{ tabsAreOpen: false }, { tabsAreOpen: true }],
  'before the layout of the section': [{ sectionIsOpen: false }, { sectionIsOpen: true }],
  'one layout after the other': [
    { localDataIsOpen: false, tabsAreOpen: false, sectionIsOpen: false },
    { localDataIsOpen: true },
    { tabsAreOpen: true },
    { sectionIsOpen: true },
  ],
};

const LINKS = [
  {
    link: '/workspace/record/42',
    page: 'record/[id]',
    query: { id: '42' },
    back: ['items'],
  },
  {
    link: '/workspace/privacy?code=one',
    page: 'privacy',
    query: { code: 'one' },
    back: ['items'],
  },
  { link: '/workspace/items', page: 'items', query: {}, back: [] },
  { link: '/settings', page: 'settings', query: {}, back: [] },
{% if context.backend %}  { link: '/settings/activity', page: 'settings/activity', query: {}, back: [] },
  { link: '/settings/permissions', page: 'settings/permissions', query: {}, back: [] },
{% endif %}  {
    link: '/profile?code=one',
    page: 'profile',
    query: { code: 'one' },
    back: [],
  },
];
/** It is open before the session, so it goes when an app takes its root stack away. */
const PUBLIC_LINK = {
  link: '/delete-profile?code=one',
  page: 'delete-profile',
  query: { code: 'one' },
  back: [],
};

describe.each(Object.entries(LAYOUTS))('when the tabs open %s', (_order, [closed, ...opening]) => {
  const links = closed?.localDataIsOpen === false ? LINKS : [...LINKS, PUBLIC_LINK];
  describe.each(Object.entries(WAYS))('a link that opens when %s', (_when, open) => {
    it.each(links)('$link goes back to $back', async ({ link, page: linked, query, back }) => {
      mockApp = { ...mockApp, ...closed };
      await open(link);
      for (const next of opening) {
        await pass(LOADING_MS);
        await change({ session: RENEWED });
        await change(next);
      }
      expect(shownPage()).toBe(linked);
      expect(screen.getByTestId('query')).toHaveTextContent(JSON.stringify(query));
      expect(router.getSearchParams()).not.toHaveProperty('initial', false);
      expect(await backPath()).toEqual(back);
    });
  });
});

it.each(LINKS.filter(({ back }) => back.length > 0))(
  '$link goes back to $back after the section lost its state update',
  async ({ link, page: linked, back }) => {
    mockSectionWritesAreLost = true;
    await startApp(link, IN_TIME_MS);
    await change({ session: SIGNED_IN });
    expect(mockLostWrites).toBeGreaterThan(0);
    expect(shownPage()).toBe(linked);
    mockSectionWritesAreLost = false;
    expect(await backPath()).toEqual(back);
  },
);

describe.each([
  ['the layout of the tabs loads', { tabsAreOpen: false }, { tabsAreOpen: true }],
  ['the local data loads', { localDataIsOpen: false }, { localDataIsOpen: true }],
] as const)('a link that arrives while %s', (_page, loading, loaded) => {
  it.each([
    { start: '/', link: '/profile?code=one', page: 'profile', back: ['index'] },
    { start: '/', link: '/workspace/privacy', page: 'privacy', back: ['items', 'index'] },
    { start: '/settings', link: '/profile', page: 'profile', back: ['index'] },
  ])('$link after a start on $start goes back to $back', async (walk) => {
    mockApp = { ...mockApp, ...loading };
    await startApp(walk.start, IN_TIME_MS);
    await change({ session: SIGNED_IN });
    await receiveLink(walk.link);
    await pass(LOADING_MS);
    await change(loaded);
    expect(shownPage()).toBe(walk.page);
    expect(await backPath()).toEqual(walk.back);
  });
});
