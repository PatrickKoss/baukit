import {
  OidcError,
  type AuthorizationFailureReason,
  type OidcErrorCode,
} from '@baukit/auth-native';
import { fireEvent, render, screen, waitFor } from '@testing-library/react-native';
import { useState{% if not context.auth_oidc %}, type PropsWithChildren{% endif %} } from 'react';
import { Text } from 'react-native';

{% if context.auth_oidc %}jest.mock('expo-auth-session', () => ({ makeRedirectUri: () => 'product://oauth' }));
jest.mock('expo-crypto', () => ({ getRandomBytesAsync: jest.fn() }));
jest.mock('expo-constants', () => ({ __esModule: true, default: { expoConfig: { extra: {} } } }));
jest.mock('@baukit/auth-native/expo', () => {
  const client = {
    session: jest.fn(),
    subscribe: jest.fn(),
    subscribeSessionExpired: jest.fn(),
    initialize: jest.fn(),
    signIn: jest.fn(),
    signOut: jest.fn(),
  };
  return { completeExpoAuthSession: jest.fn(), createExpoOidcClient: jest.fn(() => client) };
});
{% else %}jest.mock('./sign-in/local', () => ({
  signInAdapter: {
    providerLabel: 'local Keycloak',
    client: {
      session: jest.fn(),
      subscribe: jest.fn(),
      subscribeSessionExpired: jest.fn(),
      initialize: jest.fn(),
      signIn: jest.fn(),
      signOut: jest.fn(),
    },
    Provider: ({ children }: PropsWithChildren) => children,
  },
}));
{% endif %}jest.mock('react-native-safe-area-context', () => ({
  useSafeAreaInsets: () => ({ top: 0, bottom: 0, left: 0, right: 0 }),
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return {
    ...theme,
    useTheme: () => ({ mode: 'light', theme: theme.createTheme('light') }),
  };
});

import SignInScreen from '../app/(auth)/sign-in';
import { authClient, AuthProvider } from './auth';
import { initializeI18n } from './localization/i18n';
import { SIGN_IN } from './product';

const client = jest.mocked(authClient);

function Screens() {
  const [isOpen, setIsOpen] = useState(true);
  return (
    <>
      <Text
        onPress={() => {
          setIsOpen((wasOpen) => !wasOpen);
        }}
      >
        Toggle screen
      </Text>
      {isOpen ? <SignInScreen /> : null}
    </>
  );
}

async function openSignInScreen() {
  await render(
    <AuthProvider>
      <Screens />
    </AuthProvider>,
  );
  await screen.findByRole('button', { name: /^Sign in with|anmelden$/u });
}

const press = (name: string) => fireEvent.press(screen.getByRole('button', { name }));

async function refuse(
  reason?: AuthorizationFailureReason,
  code: OidcErrorCode = 'authorization_failed',
) {
  client.signIn.mockRejectedValueOnce(
    new OidcError(code, reason === undefined ? undefined : { reason }),
  );
  await openSignInScreen();
  await fireEvent.press(screen.getByRole('button', { name: /^Sign in with|anmelden$/u }));
}

beforeEach(async () => {
  await initializeI18n('en');
  SIGN_IN.openRegistration = true;
  client.subscribe.mockReturnValue(() => undefined);
  client.subscribeSessionExpired.mockReturnValue(() => undefined);
  client.initialize.mockResolvedValue(undefined);
  client.signIn.mockReset().mockResolvedValue({ status: 'cancelled', reason: 'cancel' });
  client.signOut.mockReset().mockResolvedValue({ providerLogout: 'completed' });
});

it.each([
  ['already_signed_in', /already signed in.*create a new one/u, 'Continue'],
  ['access_denied', /declined access/u, 'Sign in again'],
  ['other', /stopped with an error/u, 'Sign in again'],
] as const)('says why the provider refused with %s', async (reason, text, again) => {
  await refuse(reason);
  expect(await screen.findByRole('alert')).toHaveTextContent(text);

  await press(again);
  expect(client.signIn).toHaveBeenLastCalledWith(expect.objectContaining({ entry: 'login' }));
  expect(client.signOut).not.toHaveBeenCalled();
  await waitFor(() => {
    expect(screen.queryByRole('alert')).toBeNull();
  });
});

it('keeps the notice for a new mount of the screen', async () => {
  await refuse('already_signed_in');
  await fireEvent.press(screen.getByText('Toggle screen'));
  expect(screen.queryByRole('alert')).toBeNull();
  await fireEvent.press(screen.getByText('Toggle screen'));

  expect(screen.getByRole('alert')).toHaveTextContent(/already signed in/u);
});

it('signs out before it opens the registration form', async () => {
  await refuse('already_signed_in');
  const calls: string[] = [];
  client.signOut.mockImplementation(() => {
    calls.push('sign-out');
    return Promise.resolve({ providerLogout: 'completed' });
  });
  client.signIn.mockImplementation((options) => {
    calls.push(options?.entry ?? 'none');
    return Promise.resolve({ status: 'success', subject: 'bob' });
  });

  await press('Sign out and create account');

  await waitFor(() => {
    expect(calls).toEqual(['sign-out', 'register']);
  });
});

it('opens no form and keeps the notice when the provider did not end its session', async () => {
  await refuse('already_signed_in');
  client.signOut.mockResolvedValue({ providerLogout: 'failed' });

  await press('Sign out and create account');

  expect(await screen.findByText('Signing out did not work. Try again.')).toBeTruthy();
  expect(screen.getByText(/already signed in/u)).toBeTruthy();
  expect(client.signIn).toHaveBeenCalledTimes(1);
});

it('shows no refusal for a failure on this side', async () => {
  await refuse(undefined, 'discovery_failed');

  expect(screen.queryByRole('button', { name: 'Continue' })).toBeNull();
  expect(screen.getByRole('button', { name: /^Sign in with/u })).toBeTruthy();
});

it('opens the registration form from the sign-in screen', async () => {
  await openSignInScreen();
  await press('Create account');

  expect(client.signIn).toHaveBeenCalledWith(expect.objectContaining({ entry: 'register' }));
});

it('offers no new account while the registration is closed', async () => {
  SIGN_IN.openRegistration = false;
  await openSignInScreen();
  expect(screen.queryByRole('button', { name: 'Create account' })).toBeNull();

  client.signIn.mockRejectedValueOnce(
    new OidcError('authorization_failed', { reason: 'already_signed_in' }),
  );
  await fireEvent.press(screen.getByRole('button', { name: /^Sign in with/u }));
  await press('Sign out and start over');

  await waitFor(() => {
    expect(client.signIn).toHaveBeenLastCalledWith(expect.objectContaining({ entry: 'login' }));
  });
  expect(client.signOut).toHaveBeenCalledTimes(1);
});

it('explains the refusal in German', async () => {
  await initializeI18n('de');
  await refuse('already_signed_in');

  expect(screen.getByRole('alert')).toHaveTextContent(/schon angemeldet/u);
  expect(screen.getByRole('button', { name: 'Abmelden und Konto erstellen' })).toBeTruthy();
});
