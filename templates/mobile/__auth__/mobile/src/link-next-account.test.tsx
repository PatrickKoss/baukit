import {
  startTransition,
  useEffect,
  useState,
  type ComponentType,
  type PropsWithChildren,
  type ReactElement,
} from 'react';
import { Linking, Platform, Text } from 'react-native';
import { act, screen } from '@testing-library/react-native';
import { Slot } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';
import { PRODUCT_NAME } from './product';

type Session = Pick<ProductAuth, 'accessToken' | 'ready' | 'subject'>;

interface FreshApp {
  readonly RootLayout: ComponentType;
  readonly nativeIntent: typeof import('../app/+native-intent');
}

const mockShared = {
  react: jest.requireActual<typeof import('react')>('react'),
  jsx: jest.requireActual<typeof import('react/jsx-runtime')>('react/jsx-runtime'),
  native: jest.requireActual<typeof import('react-native')>('react-native'),
  router: jest.requireActual<typeof import('expo-router')>('expo-router'),
};
const mockLinkListeners = new Set<(event: { url: string }) => void>();
let mockSetSession: (session: Session) => void = () => undefined;

function mockUseAuth(): Session {
  const [session, setSession] = useState<Session>({ ready: false });
  useEffect(() => {
    mockSetSession = setSession;
  }, []);
  return session;
}

jest.mock('expo-linking', () => ({
  ...jest.requireActual<typeof import('expo-linking')>('expo-linking'),
  createURL: (path: string) =>
    `${jest.requireActual<typeof import('./product')>('./product').PRODUCT_NAME}://${path}`,
  getLinkingURL: () => null,
  addEventListener: (_type: 'url', listener: (event: { url: string }) => void) => {
    mockLinkListeners.add(listener);
    return { remove: () => mockLinkListeners.delete(listener) };
  },
}));
jest.mock('./auth', () => ({
  AuthProvider: ({ children }: PropsWithChildren) => children,
  useAuth: mockUseAuth,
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
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

const ADA: Session = { ready: true, accessToken: 'token-of-ada', subject: 'ada' };
const BOB: Session = { ready: true, accessToken: 'token-of-bob', subject: 'bob' };
const SIGNED_OUT: Session = { ready: true };
const PRIVACY_LINK = `${PRODUCT_NAME}://workspace/privacy`;
const SETTINGS_LINK = `${PRODUCT_NAME}://settings`;
const PROFILE_LINK = `${PRODUCT_NAME}://profile`;
const AT_ONCE_MS = 20;
const LATE_MS = 400;
const STEP_MS = 10;

/** Loads the app as a new process does, with nothing left of an earlier link. */
function startProcess(): FreshApp {
  let app: FreshApp | undefined;
  jest.isolateModules(() => {
    jest.doMock('react', () => mockShared.react);
    jest.doMock('react/jsx-runtime', () => mockShared.jsx);
    jest.doMock('react-native', () => mockShared.native);
    jest.doMock('expo-router', () => mockShared.router);
    app = {
      RootLayout: jest.requireActual<typeof import('../app/_layout')>('../app/_layout').default,
      nativeIntent: jest.requireActual<FreshApp['nativeIntent']>('../app/+native-intent'),
    };
  });
  if (app === undefined) throw new Error('the app did not load');
  return app;
}

async function pass(milliseconds: number): Promise<void> {
  for (let passed = 0; passed < milliseconds; passed += STEP_MS) {
    await act(async () => {
      await jest.advanceTimersByTimeAsync(STEP_MS);
    });
  }
}

function showing(text: string) {
  return (): ReactElement => <Text>{text}</Text>;
}

/** Opens the activity, also anew in the same process. Android then reports a used link again. */
async function openActivity(
  { RootLayout, nativeIntent }: FreshApp,
  answerMs = AT_ONCE_MS,
  link: string | null = PRIVACY_LINK,
) {
  jest.spyOn(Linking, 'getInitialURL').mockImplementation(
    () =>
      new Promise((resolve) => {
        setTimeout(() => {
          resolve(link);
        }, answerMs);
      }),
  );
  const view = await renderRouter(
    {
      _layout: RootLayout,
      '+native-intent': nativeIntent,
      '(auth)/_layout': Slot,
      '(auth)/sign-in': showing('Sign-in screen'),
      '(tabs)/_layout': Slot,
      '(tabs)/index': showing('Start screen'),
      '(tabs)/profile': showing('Profile screen'),
      '(tabs)/settings': showing('Settings screen'),
      '(tabs)/workspace/privacy': showing('Privacy screen'),
    },
    { initialUrl: null },
  );
  await pass(200);
  return view;
}

function setSession(session: Session): Promise<void> {
  return act(() => {
    mockSetSession(session);
  });
}

function setSessionInTransition(session: Session): Promise<void> {
  return act(() => {
    startTransition(() => {
      mockSetSession(session);
    });
  });
}

async function tapLink(link: string): Promise<void> {
  await act(() => {
    for (const listener of mockLinkListeners) listener({ url: link });
  });
  await pass(STEP_MS);
}

beforeEach(() => {
  jest.replaceProperty(Platform, 'OS', 'android');
});

afterEach(() => {
  jest.restoreAllMocks();
});

it('opens the link for the first account of a new process', async () => {
  const app = startProcess();
  await openActivity(app);
  await setSession(ADA);
  await pass(LATE_MS);
  expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
});

describe.each([
  ['directly', setSession],
  ['in a transition', setSessionInTransition],
])('when another account follows %s', (_how, setNext) => {
  it.each([
    ['at once', AT_ONCE_MS],
    ['late', LATE_MS],
  ])('keeps the link closed that Android reports again %s', async (_when, answerMs) => {
    const app = startProcess();
    const first = await openActivity(app);
    await setSession(ADA);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
    await setNext(BOB);
    await first.unmount();

    await openActivity(app, answerMs);
    await setSession(BOB);
    await pass(LATE_MS);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });
});

describe('a start link and a link that the running app received', () => {
  it.each([
    ['the start link at once', PRIVACY_LINK, AT_ONCE_MS],
    ['the start link late', PRIVACY_LINK, LATE_MS],
    ['the later link at once', SETTINGS_LINK, AT_ONCE_MS],
    ['the later link late', SETTINGS_LINK, LATE_MS],
  ])('stay closed for the next account when Android reports %s', async (_name, link, answerMs) => {
    const app = startProcess();
    const first = await openActivity(app);
    await setSession(ADA);
    await tapLink(SETTINGS_LINK);
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
    await setSession(SIGNED_OUT);
    await first.unmount();

    await openActivity(app, answerMs, link);
    await setSession(BOB);
    await pass(LATE_MS);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('leave the start link closed when the next account opened another one', async () => {
    const app = startProcess();
    const first = await openActivity(app);
    await setSession(ADA);
    await setSession(SIGNED_OUT);
    await setSession(BOB);
    await tapLink(SETTINGS_LINK);
    await first.unmount();

    await openActivity(app);
    await setSession(BOB);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('open again when the user taps them again', async () => {
    const app = startProcess();
    const first = await openActivity(app);
    await setSession(ADA);
    await tapLink(SETTINGS_LINK);
    await tapLink(PRIVACY_LINK);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();

    await setSession(SIGNED_OUT);
    await tapLink(PRIVACY_LINK);
    await first.unmount();
    await openActivity(app);
    await setSession(BOB);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it.each([
    ['the start link at once', PRIVACY_LINK, AT_ONCE_MS],
    ['the start link late', PRIVACY_LINK, LATE_MS],
    ['the later link at once', SETTINGS_LINK, AT_ONCE_MS],
    ['the later link late', SETTINGS_LINK, LATE_MS],
    ['no link at once', null, AT_ONCE_MS],
    ['no link late', null, LATE_MS],
  ])(
    'open only the newer one when Android reports %s before the sign-in',
    async (_name, link, answerMs) => {
      const app = startProcess();
      const first = await openActivity(app);
      await setSession(SIGNED_OUT);
      await tapLink(SETTINGS_LINK);
      await first.unmount();

      const second = await openActivity(app, answerMs, link);
      await setSession(SIGNED_OUT);
      await pass(LATE_MS);
      await setSession(ADA);
      expect(screen.getByText('Settings screen')).toBeOnTheScreen();
      await setSession(SIGNED_OUT);
      await second.unmount();

      for (const used of [PRIVACY_LINK, SETTINGS_LINK]) {
        const next = await openActivity(app, answerMs, used);
        await setSession(BOB);
        await pass(LATE_MS);
        expect(screen.getByText('Start screen')).toBeOnTheScreen();
        await setSession(SIGNED_OUT);
        await next.unmount();
      }
    },
  );

  it('give way to a new start link', async () => {
    const app = startProcess();
    const first = await openActivity(app);
    await setSession(SIGNED_OUT);
    await tapLink(SETTINGS_LINK);
    await first.unmount();

    await openActivity(app, AT_ONCE_MS, PROFILE_LINK);
    await setSession(ADA);
    expect(screen.getByText('Profile screen')).toBeOnTheScreen();
  });

  it('open only the newer one after the sign-in', async () => {
    const app = startProcess();
    const first = await openActivity(app);
    await setSession(SIGNED_OUT);
    await tapLink(SETTINGS_LINK);
    await setSession(ADA);
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
    await setSession(SIGNED_OUT);
    await first.unmount();

    await openActivity(app);
    await setSession(BOB);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });
});
