{% if context.pwa and not context.web %}import type {
  ClearSessionOptions,
  OidcSession,
  SessionExpiredEvent,
  SignInOptions,
} from '@baukit/auth-native';
import { localTokenExpiry, tokenTiming } from '@baukit/auth-native/workos';
import { OidcError, type BrowserLoginOptions, type ErasedProfile } from '@baukit/auth-web';

import { otherErasures } from '../erased-profiles';
import { heldPage } from '../held-page';
import { SessionUnconfirmedError, SignInStoppedError, type SignInClient } from './port';

type BrowserSessionEvent = Omit<SessionExpiredEvent, 'reason'> & { readonly reason: string };

/** The calls shared by the `@baukit/auth-web` browser clients (OIDC session, Clerk, WorkOS). */
export interface BrowserProviderClient {
  /** The vendor SDKs take no options. */
  login(options?: BrowserLoginOptions): Promise<void>;
  /** Left out by the vendor SDKs, which do not tell. */
  hasCallback?(): boolean;
  opensRegistration?(): boolean;
  handleCallback(): Promise<boolean>;
  /** The page with a one-time code that the backend kept. Left out by the vendor SDKs. */
  takeReturnRoute?(): string | undefined;
  /** The account that signed in last and was not signed out, also while nobody can confirm it. */
  account?(): { readonly subject: string } | undefined;
  accessToken(options?: { readonly forceRefresh?: boolean }): Promise<string | undefined>;
  subscribeSessionExpired(listener: (event: BrowserSessionEvent) => void): () => void;
  subscribeFailure?(listener: (failure: Error) => void): () => void;
  /** Left out by the vendor SDKs, which send no erasure to other tabs. */
  onOtherProfileErased?(listener: (erased: ErasedProfile) => void): () => void;
  /** The vendor SDKs take only `onSignedOut`, WorkOS also `thenLogin` without its `entry`. */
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
  let nextAccounts = 0;

  const publish = (session: OidcSession | undefined): void => {
    current = session;
    for (const listener of listeners) listener(session);
  };

  const endSession = (): void => {
    heldPage.arrive(undefined);
    accountChanges += 1;
    publish(undefined);
  };

  /** Ends the session because another tab signed in another account. */
  const leaveForNextAccount = (): void => {
    nextAccounts += 1;
    endSession();
  };

  const accessToken = async (options: { readonly forceRefresh?: boolean } = {}) => {
    const startedAt = accountChanges;
    const token = await provider().accessToken(options);
    if (startedAt !== accountChanges) return undefined;
    if (token === undefined) {
      if (current !== undefined) publish(undefined);
      return undefined;
    }
    if (current?.accessToken !== token) {
      const timing = tokenTiming(token);
      const issuedAt = Date.now();
      const justIssued = options.forceRefresh ?? false;
      publish({
        subject: timing.subject,
        accessToken: token,
        issuedAt,
        expiresAt: localTokenExpiry(timing, issuedAt, { justIssued }),
      });
    }
    return token;
  };

  return {
    current: () => current,
    changes: () => ({ accountChanges, nextAccounts }),
    listeners,
    endSession,
    leaveForNextAccount,
    accessToken,
  };
}

/** Finishes a sign-in that returned to the page, then loads the session of the remembered account. */
function sessionRestorer(
  provider: () => BrowserProviderClient,
  { accessToken, changes, current }: ReturnType<typeof publishedSession>,
): Record<'initialize' | 'restore', SignInClient['initialize']> {
  const isOutage = (cause: unknown): boolean =>
    cause instanceof OidcError && cause.retryable && provider().account?.() !== undefined;

  const restore = async (stopped?: SignInStoppedError): Promise<OidcSession | undefined> => {
    const { accountChanges, nextAccounts } = changes();
    const isOver = () => changes().accountChanges !== accountChanges;
    try {
      await accessToken();
    } catch (cause) {
      if (!isOver() && isOutage(cause)) throw new SessionUnconfirmedError({ cause: stopped });
      if (!isOver() && stopped === undefined) throw cause;
    }
    if (changes().nextAccounts !== nextAccounts) return restore(stopped);
    if (isOver()) return current();
    if (stopped !== undefined) throw stopped;
    return current();
  };

  const initialize = async () => {
    try {
      if (await provider().handleCallback()) heldPage.arrive(provider().takeReturnRoute?.());
    } catch (cause) {
      const isSignIn = !(cause instanceof OidcError && cause.code === 'refresh_failed');
      return restore(isSignIn ? stoppedSignIn(cause) : undefined);
    }
    return restore();
  };

  return { initialize, restore: () => restore() };
}

/** Builds the client on first use. A listener for failures may come before that. */
function providerOnFirstUse(create: () => BrowserProviderClient) {
  let instance: BrowserProviderClient | undefined;
  const failureListeners = new Set<(failure: Error) => void>();
  const open = (): BrowserProviderClient => {
    const opened = create();
    opened.onOtherProfileErased?.(otherErasures.report);
    opened.subscribeFailure?.((failure) => {
      for (const listener of failureListeners) listener(failure);
    });
    return opened;
  };
  return {
    provider: (): BrowserProviderClient => (instance ??= open()),
    subscribeFailure: (listener: (failure: Error) => void) => {
      failureListeners.add(listener);
      return () => {
        failureListeners.delete(listener);
      };
    },
  };
}

/**
 * Maps a browser client onto the app's sign-in client for the Expo web build.
 * The browser client keeps the access token in memory and leaves refresh to an
 * HttpOnly cookie or the vendor SDK, so nothing token-shaped reaches web storage.
 */
export function browserSignInClient(create: () => BrowserProviderClient): SignInClient {
  const { provider, subscribeFailure } = providerOnFirstUse(create);
  const published = publishedSession(provider);
  const { current, listeners, endSession, leaveForNextAccount, accessToken } = published;
  const nextAccountListeners = new Set<(restore: SignInClient['initialize']) => void>();
  const { initialize, restore } = sessionRestorer(provider, published);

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
          leaveForNextAccount();
          for (const follow of nextAccountListeners) follow(restore);
          return;
        }
        endSession();
        const mapped = expiredEvent(event);
        if (mapped !== undefined) listener(mapped);
      }),
    subscribeFailure,
    subscribeNextAccount: (listener) => {
      nextAccountListeners.add(listener);
      return () => {
        nextAccountListeners.delete(listener);
      };
    },
    accessToken,
    signIn: async (options) => {
      const returnRoute = heldPage.takeRequested();
      await provider().login(returnRoute === undefined ? options : { ...options, returnRoute });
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