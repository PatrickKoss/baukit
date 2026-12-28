import { act, renderHook, waitFor } from '@testing-library/react-native';
import type { PropsWithChildren } from 'react';
import { fakeAccessToken } from '@baukit/api-runtime/testing';
{% if context.auth_oidc %}import { createExpoOidcClient as createClient } from '@baukit/auth-native/expo';
{% endif %}import {
  appearanceStateDecoration,
  OidcError,
  type OidcSession,
  type SessionExpiredEvent,
} from '@baukit/auth-native';

jest.mock('expo-network', () => ({
  addNetworkStateListener: () => ({ remove: () => undefined }),
  getNetworkStateAsync: () => Promise.resolve({ isConnected: true }),
}));
{% if context.auth_oidc %}jest.mock('expo-auth-session', () => ({ makeRedirectUri: () => 'product://oauth' }));
jest.mock('expo-crypto', () => ({ getRandomBytesAsync: jest.fn() }));
jest.mock('expo-constants', () => ({
  __esModule: true,
  default: {
    expoConfig: {
      extra: {
        oidcAudience: 'https://api.example.test',
        oidcResource: 'https://api.example.test',
        oidcScopes: 'openid api/read',
        oidcOfflineAccess: false,
      },
    },
  },
}));
jest.mock('@baukit/auth-native/expo', () => {
  const client = {
    session: jest.fn(),
    subscribe: jest.fn(),
    subscribeSessionExpired: jest.fn(),
    initialize: jest.fn(),
    accessToken: jest.fn(),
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
      accessToken: jest.fn(),
      signIn: jest.fn(),
      signOut: jest.fn(),
    },
    Provider: ({ children }: PropsWithChildren) => children,
  },
}));
{% endif %}
import { authClient, AuthProvider, useAuth } from './auth';
import { SessionUnconfirmedError, SignInStoppedError } from './sign-in/port';
{% if context.auth_oidc %}import { authStorage } from './auth-storage';
{% endif %}
const client = jest.mocked(authClient);
{% if context.auth_oidc %}const clientEnvironment = jest.mocked(createClient).mock.calls[0]?.[1];
const clientConfiguration = jest.mocked(createClient).mock.calls[0]?.[0];
{% endif %}const REFRESH_LEAD_MS = 30_000;

const RECEIVED_EARLIER = 0;

function session(overrides: Partial<OidcSession> = {}): OidcSession {
  return {
    subject: 'subject-123',
    accessToken: 'access-token',
    issuedAt: Date.now(),
    expiresAt: Date.now() + 5 * 60_000,
    ...overrides,
  };
}

function wrapper({ children }: PropsWithChildren) {
  return <AuthProvider>{children}</AuthProvider>;
}

async function renderAuth() {
  const rendered = await renderHook(() => useAuth(), { wrapper });
  await waitFor(() => {
    expect(rendered.result.current.ready).toBe(true);
  });
  return rendered;
}

let sessionListener: ((next: OidcSession | undefined) => void) | undefined;
let expiredListener: ((event: SessionExpiredEvent) => void) | undefined;
const unsubscribe = jest.fn();
const unsubscribeExpired = jest.fn();

beforeEach(() => {
  sessionListener = undefined;
  expiredListener = undefined;
  client.subscribe.mockImplementation((listener) => {
    sessionListener = listener;
    return unsubscribe;
  });
  client.subscribeSessionExpired.mockImplementation((listener) => {
    expiredListener = listener;
    return unsubscribeExpired;
  });
  client.session.mockReturnValue(undefined);
  client.initialize.mockResolvedValue(undefined);
  client.accessToken.mockResolvedValue('access-token');
});

afterEach(() => {
  jest.useRealTimers();
});

describe('useAuth', () => {
{% if context.auth_oidc %}  it('passes external API token binding and scopes from Expo configuration', () => {
    expect(clientConfiguration).toMatchObject({
      audience: 'https://api.example.test',
      resource: 'https://api.example.test',
      scopes: ['openid', 'api/read'],
      offlineAccess: false,
    });
  });

  it('uses the SecureStore storage port', () => {
    expect(clientEnvironment?.storage).toBe(authStorage);
  });

{% endif %}  it('requires the provider', async () => {
    jest.spyOn(console, 'error').mockImplementation(() => undefined);

    await expect(renderHook(() => useAuth())).rejects.toThrow(
      'useAuth must be used within AuthProvider.',
    );
  });

  it('exposes the restored session once initialization finishes', async () => {
    client.initialize.mockResolvedValue(session());

    const { result } = await renderAuth();

    expect(result.current).toMatchObject({
      providerLabel: 'local Keycloak',
      accessToken: 'access-token',
      subject: 'subject-123',
      ready: true,
      sessionExpired: false,
    });
    expect(result.current.error).toBeUndefined();
  });

  it('reads the user and organization from the access token', async () => {
    const accessToken = fakeAccessToken({
      sub: 'subject-123',
      sid: 'sess_1',
      org_id: 'org_local',
      role: 'admin',
      permissions: ['items:read'],
    });
    client.initialize.mockResolvedValue(session({ accessToken }));

    const { result } = await renderAuth();

    expect(result.current.session).toEqual({
      sessionId: 'sess_1',
      user: { id: 'subject-123' },
      organization: { id: 'org_local', role: 'admin', permissions: ['items:read'] },
    });
  });

  it('reports that the sign-in service did not answer when initialization fails', async () => {
    client.initialize.mockRejectedValue(new OidcError('discovery_failed'));

    const { result } = await renderAuth();

    expect(result.current.error).toEqual({ text: 'signInUnreachable' });
    expect(result.current.subject).toBeUndefined();
  });

  it('follows session changes and unsubscribes on unmount', async () => {
    const { result, unmount } = await renderAuth();
    expect(result.current.subject).toBeUndefined();

    await act(() => {
      sessionListener?.(session({ subject: 'subject-456' }));
    });
    expect(result.current.subject).toBe('subject-456');

    await unmount();
    expect(unsubscribe).toHaveBeenCalledTimes(1);
    expect(unsubscribeExpired).toHaveBeenCalledTimes(1);
  });

  it.each(['refresh_rejected', 'refresh_unavailable', 'profile_erased'] as const)(
    'announces an expired session for %s',
    async (reason) => {
      const { result } = await renderAuth();

      await act(() => {
        expiredListener?.({ type: 'session-expired', reason });
      });

      expect(result.current.sessionExpired).toBe(true);
      expect(result.current.sessionExpiredReason).toBe(reason);
      expect(result.current.announcement).toEqual({ text: 'sessionExpired' });
    },
  );

  it('keeps a new session when the end of the last one is reported late', async () => {
    const { result } = await renderAuth();
    const next = session({ subject: 'subject-456' });
    client.session.mockReturnValue(next);

    await act(() => sessionListener?.(next));
    await act(() => {
      expiredListener?.({ type: 'session-expired', reason: 'refresh_rejected' });
    });

    client.session.mockReturnValue(undefined);
    expect(result.current).toMatchObject({ subject: 'subject-456', sessionExpired: false });
    expect(result.current.announcement).toBeUndefined();
  });

  it('announces an end that comes while the app restores the session', async () => {
    client.initialize.mockImplementation(() => {
      sessionListener?.(undefined);
      expiredListener?.({ type: 'session-expired', reason: 'refresh_rejected' });
      return Promise.resolve(undefined);
    });

    const { result } = await renderAuth();

    expect(result.current).toMatchObject({
      sessionExpired: true,
      sessionExpiredReason: 'refresh_rejected',
    });
    expect(result.current.announcement).toEqual({ text: 'sessionExpired' });
  });

  it('does not renew a token again right after the device received it', async () => {
    jest.useFakeTimers();
    const receivedAt = Date.now();
    client.initialize.mockResolvedValue(session({ issuedAt: receivedAt, expiresAt: receivedAt }));
    client.accessToken.mockResolvedValue('access-token');
    await renderAuth();

    await act(() => jest.advanceTimersByTimeAsync(9_000));
    expect(client.accessToken.mock.calls).toHaveLength(0);
    await act(() => jest.advanceTimersByTimeAsync(1_000));
    expect(client.accessToken.mock.calls).toHaveLength(1);
  });

  it('keeps a transient renewal failure silent while the token is still valid', async () => {
    jest.useFakeTimers();
    const expiresInMs = REFRESH_LEAD_MS + 10_000;
    client.initialize.mockResolvedValue(
      session({ issuedAt: RECEIVED_EARLIER, expiresAt: Date.now() + expiresInMs }),
    );
    client.accessToken.mockRejectedValue(new OidcError('refresh_failed', { retryable: true }));
    const { result } = await renderAuth();

    await act(() => jest.advanceTimersByTimeAsync(expiresInMs - REFRESH_LEAD_MS - 1));
    expect(client.accessToken.mock.calls).toHaveLength(0);

    await act(() => jest.advanceTimersByTimeAsync(1));
    expect(client.accessToken.mock.calls).toHaveLength(1);
    expect(result.current.error).toBeUndefined();
  });

  it('reports a transient renewal failure once the token has expired', async () => {
    jest.useFakeTimers();
    client.initialize.mockResolvedValue(
      session({ issuedAt: RECEIVED_EARLIER, expiresAt: Date.now() - 1 }),
    );
    client.accessToken.mockRejectedValue(new OidcError('refresh_failed', { retryable: true }));
    const { result } = await renderAuth();

    await act(() => jest.advanceTimersByTimeAsync(0));

    expect(client.accessToken.mock.calls).toHaveLength(1);
    expect(result.current.error).toEqual({ text: 'sessionNotRenewed' });
  });

  it('reports a terminal renewal failure before expiry and stops renewing', async () => {
    jest.useFakeTimers();
    const expiresInMs = REFRESH_LEAD_MS + 10_000;
    client.initialize.mockResolvedValue(
      session({ issuedAt: RECEIVED_EARLIER, expiresAt: Date.now() + expiresInMs }),
    );
    client.accessToken.mockRejectedValue(new OidcError('refresh_failed', { retryable: false }));
    const { result } = await renderAuth();

    await act(() => jest.advanceTimersByTimeAsync(expiresInMs - REFRESH_LEAD_MS));
    expect(result.current.error).toEqual({ text: 'sessionNotRenewed' });

    await act(() => jest.advanceTimersByTimeAsync(10 * 60_000));
    expect(client.accessToken.mock.calls).toHaveLength(1);
  });

  it('passes the app appearance to the login page and clears earlier feedback', async () => {
    client.signIn.mockResolvedValue({ status: 'success', subject: 'subject-123' });
    const { result } = await renderAuth();
    await act(() => {
      expiredListener?.({ type: 'session-expired', reason: 'refresh_rejected' });
    });

    const outcome = await act(() => result.current.signIn('dark'));

    expect(outcome).toEqual({ status: 'success', subject: 'subject-123' });
    expect(client.signIn.mock.calls).toEqual([
      [{ stateDecoration: appearanceStateDecoration({ mode: 'dark' }) }],
    ]);
    expect(result.current.sessionExpired).toBe(false);
    expect(result.current.sessionExpiredReason).toBeUndefined();
    expect(result.current.announcement).toBeUndefined();
  });

  it('announces a cancelled sign-in without an appearance', async () => {
    client.signIn.mockResolvedValue({ status: 'cancelled', reason: 'cancel' });
    const { result } = await renderAuth();

    await act(() => result.current.signIn());

    expect(client.signIn.mock.calls).toEqual([[{}]]);
    expect(result.current.announcement).toEqual({ text: 'signInCancelled' });
  });

  it('reports a failed sign-in', async () => {
    client.signIn.mockRejectedValue(new Error('network down'));
    const { result } = await renderAuth();

    const outcome = await act(() => result.current.signIn());

    expect(outcome).toBeUndefined();
    expect(result.current.error).toEqual({ text: 'signInFailed' });
  });

  it('returns the sign-out result and reports a failed sign-out', async () => {
    client.signOut.mockResolvedValueOnce({ providerLogout: 'completed' });
    client.signOut.mockRejectedValueOnce(new Error('network down'));
    const { result } = await renderAuth();

    const completed = await act(() => result.current.signOut());
    const failed = await act(() => result.current.signOut());

    expect(completed).toEqual({ providerLogout: 'completed' });
    expect(failed).toBeUndefined();
    expect(result.current.error).toEqual({ text: 'signOutFailed' });
  });

  it('tells a failed provider logout apart from an account that is still signed in', async () => {
    client.signOut.mockResolvedValue({ providerLogout: 'failed' });
    const { result } = await renderAuth();

    client.session.mockReturnValue(undefined);
    const locallyEnded = await act(() => result.current.signOut());
    client.session.mockReturnValue(session());
    const stillSignedIn = await act(() => result.current.signOut());

    expect(locallyEnded).toEqual({ providerLogout: 'failed' });
    expect(stillSignedIn).toBeUndefined();
  });

  it.each([true, false])(
    'tells until the client is ready that it finishes a sign-in, or opens the registration: %s',
    async (openingRegistration) => {
      let finish: (next: OidcSession) => void = () => undefined;
      client.initialize.mockReturnValue(
        new Promise((resolve) => {
          finish = resolve;
        }),
      );
      const hasCallback = jest.fn(() => true);
      Object.assign(authClient, { hasCallback, opensRegistration: () => openingRegistration });
      const { result } = await renderHook(() => useAuth(), { wrapper });
      expect(result.current).toMatchObject({
        ready: false,
        finishingSignIn: true,
        openingRegistration,
      });

      await act(() => {
        finish(session());
      });
      expect(result.current).toMatchObject({
        ready: true,
        finishingSignIn: false,
        openingRegistration: false,
      });
      hasCallback.mockReturnValue(false);
    },
  );

  it('keeps the account from before when a sign-in stopped, until the next step', async () => {
    const restore = () => {
      sessionListener?.(session());
      return Promise.reject(new SignInStoppedError());
    };
    client.initialize.mockImplementation(restore);
    client.signIn.mockResolvedValue({ status: 'cancelled', reason: 'cancel' });

    const { result } = await renderAuth();
    expect(result.current).toMatchObject({ subject: 'subject-123', signInStopped: true });
    expect(result.current.error).toBeUndefined();

    await act(() => result.current.signIn());
    expect(result.current.signInStopped).not.toBe(true);
  });

  it('shows no session while the provider cannot confirm it, and takes it on a retry', async () => {
    client.initialize.mockRejectedValueOnce(new SessionUnconfirmedError());
    client.initialize.mockResolvedValue(session());
    const { result } = await renderHook(() => useAuth(), { wrapper });
    await waitFor(() => {
      expect(result.current.sessionUnavailable).toBe(true);
    });
    expect(result.current).toMatchObject({ ready: false, finishingSignIn: false });
    expect(result.current.accessToken).toBeUndefined();
    expect(result.current.subject).toBeUndefined();
    expect(result.current.error).toBeUndefined();

    await act(() => {
      result.current.retrySession?.();
    });

    expect(result.current).toMatchObject({
      ready: true,
      sessionUnavailable: false,
      subject: 'subject-123',
    });
  });

  it('says that a sign-in stopped, also while the session is unconfirmed', async () => {
    client.initialize.mockRejectedValueOnce(
      new SessionUnconfirmedError({ cause: new SignInStoppedError() }),
    );
    const { result } = await renderHook(() => useAuth(), { wrapper });

    await waitFor(() => {
      expect(result.current.sessionUnavailable).toBe(true);
    });
    expect(result.current.signInStopped).toBe(true);
  });

  it.each([
    [
      'the session expires',
      () => expiredListener?.({ type: 'session-expired', reason: 'refresh_rejected' }),
    ],
    ['another account signs in', () => sessionListener?.(session({ subject: 'subject-456' }))],
  ])('forgets that a sign-in stopped when %s', async (_when, happen) => {
    client.initialize.mockImplementation(() => {
      sessionListener?.(session());
      return Promise.reject(new SignInStoppedError());
    });
    const { result } = await renderAuth();
    expect(result.current.signInStopped).toBe(true);

    await act(() => {
      happen();
    });

    expect(result.current.signInStopped).not.toBe(true);
  });

  it('shows a single running sign-out and an account that signed in meanwhile', async () => {
    client.initialize.mockResolvedValue(session());
    client.session.mockReturnValue(session());
    const { result } = await renderAuth();
    let answer: (value: { providerLogout: 'unavailable' }) => void = () => undefined;
    client.signOut.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    );
    client.signOut.mockClear();
    let signOut: ReturnType<typeof result.current.signOut> = Promise.resolve(undefined);
    let second = signOut;

    await act(() => {
      signOut = result.current.signOut();
      second = result.current.signOut();
    });
    await expect(second).resolves.toBeUndefined();
    expect(client.signOut).toHaveBeenCalledTimes(1);
    expect(result.current.signingOut).toBe(true);
    client.session.mockReturnValue(session({ subject: 'subject-456' }));
    await act(() => {
      answer({ providerLogout: 'unavailable' });
    });

    await expect(signOut).resolves.toEqual({
      providerLogout: 'unavailable',
      anotherSignedIn: true,
    });
    expect(result.current.signingOut).toBe(false);
  });

  it('lets the next account sign out while the sign-out of the one before still runs', async () => {
    client.initialize.mockResolvedValue(session());
    client.session.mockReturnValue(session());
    const { result } = await renderAuth();
    const answers: ((value: { providerLogout: 'completed' }) => void)[] = [];
    client.signOut.mockReset();
    client.signOut.mockImplementation(
      () =>
        new Promise((resolve) => {
          answers.push(resolve);
        }),
    );
    await act(() => {
      void result.current.signOut();
    });
    expect(result.current.signingOut).toBe(true);

    const next = session({ subject: 'subject-456' });
    client.session.mockReturnValue(next);
    await act(() => {
      sessionListener?.(next);
    });
    expect(result.current.signingOut).toBe(false);

    await act(() => {
      void result.current.signOut();
    });
    expect(client.signOut).toHaveBeenCalledTimes(2);
    await act(() => {
      answers[0]?.({ providerLogout: 'completed' });
    });
    expect(result.current.signingOut).toBe(true);
    client.session.mockReturnValue(undefined);
    await act(() => {
      answers[1]?.({ providerLogout: 'completed' });
    });
    expect(result.current.signingOut).toBe(false);
  });

  it('keeps an account that signed in while the old one was signing out', async () => {
    client.initialize.mockResolvedValue(session());
    const { result } = await renderAuth();
    client.session.mockReturnValue(session({ subject: 'subject-456' }));
    client.signOut.mockClear();

    await act(() => result.current.signOut());

    expect(client.signOut).not.toHaveBeenCalled();
  });
});
