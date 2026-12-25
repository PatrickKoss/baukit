import type { PropsWithChildren } from 'react';
import { Platform, Text } from 'react-native';
import { act, fireEvent, screen } from '@testing-library/react-native';
import type { ProductProfileErasureResult } from '@baukit/data-contracts';
import { router } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

type Session = Pick<ProductAuth, 'accessToken' | 'ready' | 'subject'>;

let mockSession: Session = { ready: true };
const mockSessionListeners = new Set<() => void>();
const mockLinkListeners = new Set<(event: { url: string }) => void>();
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
  useAuth: () =>
    jest.requireActual<typeof import('react')>('react').useSyncExternalStore(
      (listener) => {
        mockSessionListeners.add(listener);
        return () => mockSessionListeners.delete(listener);
      },
      () => mockSession,
    ),
}));
jest.mock('./api', () => ({
  currentUser: () => new Promise(() => undefined),
  telemetry: { captureError: jest.fn() },
}));
jest.mock('./consent', () => ({ useAccountConsent: jest.fn() }));
jest.mock('./local-data', () => ({
  AuthenticatedLocalDataProvider: ({ children }: PropsWithChildren) => children,
  useAuthenticatedLocalData: () => ({
    state: { status: 'ready', partition: { subject: 'profile' } },
    erase: jest.fn(),
  }),
}));
jest.mock('./app-shell', () => ({
  AppShell: ({ children }: PropsWithChildren) => children,
  useAppPreferences: () => ({ resetPreferenceIdentity: jest.fn() }),
}));
jest.mock('./delete-profile', () => ({
  createDeleteProfileClient: jest.fn(),
  deleteProfile: jest.fn(),
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

import RootLayout from '../app/_layout';
import * as nativeIntent from '../app/+native-intent';
import AuthLayout from '../app/(auth)/_layout';
import TabLayout from '../app/(tabs)/_layout';
import DeleteProfileRoute from '../app/delete-profile';
import { deleteProfile } from './delete-profile';
import { englishErasureCopy as copy } from './delete-profile-copy';
import { initializeI18n } from './localization/i18n';
import { PRODUCT_NAME } from './product';

const ADA: Session = { ready: true, accessToken: 'token of ada', subject: 'ada' };
const BOB: Session = { ready: true, accessToken: 'token of bob', subject: 'bob' };
const SIGNED_OUT: Session = { ready: true };
const error = { stage: 'server', cause: 'Error' } as const;
const receipt = { operationId: 'operation', status: 'completed' } as const;

const app = {
  _layout: RootLayout,
  '+native-intent': nativeIntent,
  '(auth)/_layout': AuthLayout,
  '(auth)/sign-in': () => <Text>Sign-in screen</Text>,
  '(tabs)/_layout': TabLayout,
  '(tabs)/index': () => <Text>Today screen</Text>,
  '(tabs)/workspace': () => <Text>Workspace screen</Text>,
  '(tabs)/profile': () => <Text>Profile screen</Text>,
  '(tabs)/settings': () => <Text>Settings screen</Text>,
{% if context.backend %}  'settings/activity': () => null,
  'settings/permissions': () => null,
{% endif %}  'delete-profile': DeleteProfileRoute,
};

let finishDeletion: (result: ProductProfileErasureResult) => void;
let failDeletion: (cause: Error) => void;

async function changeSession(session: Session): Promise<void> {
  await act(() => {
    mockSession = session;
    for (const listener of mockSessionListeners) listener();
  });
}

async function receiveLink(path: string): Promise<void> {
  await act(async () => {
    for (const listener of mockLinkListeners) listener({ url: `${PRODUCT_NAME}:/${path}` });
    await Promise.resolve();
  });
}

async function press(name: string): Promise<void> {
  await fireEvent.press(screen.getByRole('button', { name }));
}

async function goBack(): Promise<void> {
  await act(() => {
    router.back();
  });
}

async function goTo(href: '/profile' | '/delete-profile'): Promise<void> {
  await act(() => {
    router.push(href);
  });
}

async function goToSignIn(): Promise<void> {
  await act(() => {
    router.replace('/sign-in');
  });
  expect(screen.getByText('Sign-in screen')).toBeOnTheScreen();
}

async function openDeletion(): Promise<void> {
  mockSession = ADA;
  await renderRouter(app, { initialUrl: '/' });
  await goTo('/profile');
  await goTo('/delete-profile');
  await press(copy.continue);
}

async function startDeletion(): Promise<void> {
  await openDeletion();
  await press(copy.confirm);
  expect(screen.getByText(copy.busy)).toBeOnTheScreen();
}

beforeEach(async () => {
  jest.replaceProperty(Platform, 'OS', 'android');
  await initializeI18n('en');
  jest.mocked(deleteProfile).mockImplementation(
    () =>
      new Promise((resolve, reject) => {
        finishDeletion = resolve;
        failDeletion = reject;
      }),
  );
});

afterEach(() => {
  jest.restoreAllMocks();
});

it('opens a link at once before the deletion starts', async () => {
  await openDeletion();
  await receiveLink('/settings');
  expect(screen.getByText('Settings screen')).toBeOnTheScreen();
});

it.each([
  [
    'was refused',
    copy.serverFailure,
    () => {
      finishDeletion({ status: 'server-failure', error, warnings: [] });
    },
  ],
  [
    'was not confirmed',
    copy.ambiguous,
    () => {
      finishDeletion({ status: 'ambiguous', error, warnings: [] });
    },
  ],
  [
    'did not start',
    copy.preparationFailure,
    () => {
      failDeletion(new Error('no token'));
    },
  ],
])('opens the last link after the person leaves a deletion that %s', async (_how, text, end) => {
  await startDeletion();
  await receiveLink('/profile');
  expect(screen.getByText(copy.busy)).toBeOnTheScreen();
  await act(end);
  expect(screen.getByText(text)).toBeOnTheScreen();
  await receiveLink('/settings');
  expect(screen.getByText(text)).toBeOnTheScreen();

  await goBack();
  expect(screen.getByText('Settings screen')).toBeOnTheScreen();
  await goBack();
  expect(screen.getByText('Today screen')).toBeOnTheScreen();
  await receiveLink('/profile');
  expect(screen.getByText('Profile screen')).toBeOnTheScreen();
});

it('keeps the link while the person tries the deletion again', async () => {
  await startDeletion();
  await receiveLink('/settings');
  await act(() => {
    finishDeletion({ status: 'server-failure', error, warnings: [] });
  });
  await press(copy.retry);
  await act(() => {
    finishDeletion({ status: 'server-failure', error, warnings: [] });
  });
  await goBack();
  expect(screen.getByText('Settings screen')).toBeOnTheScreen();
});

it('shows the result of a deletion and drops the link of the erased account', async () => {
  await startDeletion();
  await receiveLink('/settings');
  await changeSession(SIGNED_OUT);
  await receiveLink('/workspace');
  expect(screen.getByText(copy.busy)).toBeOnTheScreen();
  await act(() => {
    finishDeletion({ status: 'erased', receipt, warnings: [] });
  });
  expect(screen.getByText(copy.erased)).toBeOnTheScreen();
  await goToSignIn();
  await changeSession(BOB);
  expect(screen.getByText('Today screen')).toBeOnTheScreen();
});

it('keeps a link that arrives after the result for the next sign-in', async () => {
  await startDeletion();
  await changeSession(SIGNED_OUT);
  await act(() => {
    finishDeletion({ status: 'erased', receipt, warnings: [] });
  });
  await receiveLink('/settings');
  await goToSignIn();
  await changeSession(BOB);
  expect(screen.getByText('Settings screen')).toBeOnTheScreen();
});

it('drops the link when the profile is gone and the sign-out failed', async () => {
  await startDeletion();
  await receiveLink('/settings');
  await act(() => {
    finishDeletion({ status: 'signout-failure', receipt, error, warnings: [] });
  });
  expect(screen.getByText(copy.signoutFailure)).toBeOnTheScreen();
  await goBack();
  expect(screen.getByText('Profile screen')).toBeOnTheScreen();
});

it('drops the link when the session ends after a failed deletion', async () => {
  await startDeletion();
  await receiveLink('/settings');
  await act(() => {
    finishDeletion({ status: 'server-failure', error, warnings: [] });
  });
  await changeSession(SIGNED_OUT);
  expect(screen.getByText(copy.serverFailure)).toBeOnTheScreen();
  await goToSignIn();
  await changeSession(BOB);
  expect(screen.getByText('Today screen')).toBeOnTheScreen();
});
