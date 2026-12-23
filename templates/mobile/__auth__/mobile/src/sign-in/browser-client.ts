{% if context.pwa and not context.web %}import type {
  ClearSessionOptions,
  OidcSession,
  SessionExpiredEvent,
  SignInOptions,
} from '@baukit/auth-native';
import { tokenTiming } from '@baukit/auth-native/workos';
import { OidcError } from '@baukit/auth-web';

import { SessionUnconfirmedError, SignInStoppedError, type SignInClient } from './port';

type BrowserSessionEvent = Omit<SessionExpiredEvent, 'reason'> & { readonly reason: string };

/** The calls shared by the `@baukit/auth-web` browser clients (OIDC session, Clerk, WorkOS). */
export interface BrowserProviderClient {
  /** The vendor SDKs take no options. */
  login(options?: SignInOptions): Promise<void>;
  /** Left out by the vendor SDKs, which do not tell. */
  hasCallback?(): boolean;
  opensRegistration?(): boolean;
  handleCallback(): Promise<boolean>;
  /** The account that signed in last and was not signed out, also while nobody can confirm it. */
  account?(): { readonly subject: string } | undefined;
  accessToken(options?: { readonly forceRefresh?: boolean }): Promise<string | undefined>;
  subscribeSessionExpired(listener: (event: BrowserSessionEvent) => void): () => void;
  /** The vendor SDKs take only `onSignedOut`. */
  logout(options?: {
    readonly onSignedOut?: () => void;
    readonly endIdpSession?: 'always';
    readonly thenLogin?: SignInOptions;
  }): Promise<boolean>;
  clearSession(options?: ClearSessionOptions): void;
}

function expiredEvent(event: BrowserSessionEvent): SessionExpiredEvent | undefined {
  const { reason } = event;
  if (reason === 'refresh_rejected' || reason === 'profile_erased') {
    return { ...event, reason };
  }
  return undefined;
}

function stoppedSignIn(cause: unknown): SignInStoppedError {
  const isRefusal = cause instanceof OidcError && cause.code === 'authorization_failed';
  return new SignInStoppedError({ cause }, isRefusal ? (cause.reason ?? 'other') : undefined);
}

/** The session the app sees, which follows the account the browser client holds. */
function publishedSession(provider: () => BrowserProviderClient) {
  const listeners = new Set<(session: OidcSession | undefined) => void>();
  let current: OidcSession | undefined;
  let accountChanges = 0;

  const publish = (session: OidcSession | undefined): void => {
    current = session;
    for (const listener of listeners) listener(session);
  };

  const endSession = (): void => {
    accountChanges += 1;
    publish(undefined);
  };

  const accessToken = async (options: { readonly forceRefresh?: boolean } = {}) => {
    const issuedAt = Date.now();
    const startedAt = accountChanges;
    const token = await provider().accessToken(options);
    if (startedAt !== accountChanges) return undefined;
    if (token === undefined) {
      if (current !== undefined) publish(undefined);
      return undefined;
    }
    const timing = tokenTiming(token);
    if (current?.accessToken !== token) {
      publish({
        subject: timing.subject,
        accessToken: token,
        issuedAt,
        expiresAt: timing.expiresAt,
      });
    }
    return token;
  };

  /** Publishes the account another tab signed in, without a sign-out in between. */
  const loadNextAccount = async (unavailable: () => void): Promise<void> => {
    endSession();
    const change = accountChanges;
    try {
      await accessToken();
    } catch {
      if (change === accountChanges) unavailable();
    }
  };

  return { current: () => current, listeners, endSession, accessToken, loadNextAccount };
}

/** Finishes a sign-in that returned to the page, then loads the session of the remembered account. */
function sessionRestorer(
  provider: () => BrowserProviderClient,
  { accessToken, current }: Pick<ReturnType<typeof publishedSession>, 'accessToken' | 'current'>,
): SignInClient['initialize'] {
  const isOutage = (cause: unknown): boolean =>
    cause instanceof OidcError && cause.retryable && provider().account?.() !== undefined;

  const restore = async (stopped?: SignInStoppedError): Promise<OidcSession | undefined> => {
    try {
      await accessToken();
    } catch (cause) {
      if (isOutage(cause)) throw new SessionUnconfirmedError({ cause: stopped });
      if (stopped === undefined) throw cause;
    }
    if (stopped !== undefined) throw stopped;
    return current();
  };

  return async () => {
    try {
      await provider().handleCallback();
    } catch (cause) {
      const isSignIn = !(cause instanceof OidcError && cause.code === 'refresh_failed');
      return restore(isSignIn ? stoppedSignIn(cause) : undefined);
    }
    return restore();
  };
}

/**
 * Maps a browser client onto the app's sign-in client for the Expo web build.
 * The browser client keeps the access token in memory and leaves refresh to an
 * HttpOnly cookie or the vendor SDK, so nothing token-shaped reaches web storage.
 */
export function browserSignInClient(create: () => BrowserProviderClient): SignInClient {
  let instance: BrowserProviderClient | undefined;
  const provider = (): BrowserProviderClient => (instance ??= create());
  const { current, listeners, endSession, accessToken, loadNextAccount } =
    publishedSession(provider);

  const initialize = sessionRestorer(provider, { accessToken, current });

  return {
    session: current,
    hasCallback: () => typeof window !== 'undefined' && provider().hasCallback?.() === true,
    opensRegistration: () =>
      typeof window !== 'undefined' && provider().opensRegistration?.() === true,
    initialize,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    subscribeSessionExpired: (listener) =>
      provider().subscribeSessionExpired((event) => {
        if (event.reason === 'account_changed') {
          void loadNextAccount(() => {
            listener({ type: 'session-expired', reason: 'refresh_unavailable' });
          });
          return;
        }
        endSession();
        const mapped = expiredEvent(event);
        if (mapped !== undefined) listener(mapped);
      }),
    accessToken,
    signIn: async (options) => {
      await provider().login(options);
      const token = await accessToken();
      const session = current();
      if (token === undefined || session === undefined) {
        return { status: 'redirecting' };
      }
      return { status: 'success', subject: session.subject };
    },
    signOut: async () => {
      try {
        const leaving = await provider().logout({ onSignedOut: endSession });
        return { providerLogout: leaving ? 'completed' : 'unavailable' };
      } catch {
        return { providerLogout: 'failed' };
      }
    },
    signOutThenSignIn: async (options) => {
      await provider().logout({
        endIdpSession: 'always',
        thenLogin: options,
        onSignedOut: endSession,
      });
    },
    clearSession: (options = {}) => {
      provider().clearSession(options);
      endSession();
      return Promise.resolve();
    },
  };
}
{% endif %}