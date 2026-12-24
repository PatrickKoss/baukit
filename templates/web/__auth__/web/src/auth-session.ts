import { useCallback, useEffect, useState } from 'react';
import type { QueryClient } from '@tanstack/react-query';
import { unverifiedTokenAccount, type TokenAccount } from '@baukit/api-runtime';
import { ignoreFailure } from '@baukit/async';
import { useAsyncAction } from '@baukit/async/react';
import {
  OidcError,
  safeAuthErrorMessage,
  type LoginEntry,
  type SessionExpiredEvent,
  type SessionExpiredReason,
} from '@baukit/auth-web';
import {
  isPersistenceIdentityMismatchError,
  recheckServerSubjectBeforeSyncAdoption,
} from '@baukit/data-contracts';

import { analytics } from './analytics';
import { currentUser, telemetry, type CurrentUser } from './api';
import { authClient } from './auth';
import { apiSessionSubject, confirmApiSession, endApiSession } from './api-session';
import { catalogLanguage, useLanguage } from './localization/language';
import type { AppRoute } from './routes';
import { isSessionOutage, sessionFailure } from './session-failure';
import { settingsCopy } from './settings/copy';
import {
  useAuthenticatedLocalData,
  type AuthenticatedLocalData,
  type LocalDataState,
} from './local-data';

type CachePartition = Extract<LocalDataState, { status: 'ready' }>['partition'];
import type { SignInSession } from './sign-in/port';
import {
  forgetSignInRefusal,
  keepSignInRefusal,
  useSignInRefusal,
  type SignInRefusal,
} from './sign-in-refusal';

export interface SignInRequest {
  /** `register` opens the registration form. */
  readonly entry?: LoginEntry;
  /** The page to open after the sign-in, instead of the current one. */
  readonly returnTo?: AppRoute;
}

export interface AuthSession {
  readonly authenticated: boolean;
  readonly sessionExpiredReason: SessionExpiredReason | undefined;
  /** True while the page finishes a sign-in. `authenticated` is false until then. */
  readonly finishingSignIn: boolean;
  /** True while `finishingSignIn` is, when the page leaves for the registration form of the provider. */
  readonly openingRegistration: boolean;
  readonly authError: string | undefined;
  readonly setAuthError: (message: string | undefined) => void;
  readonly user: CurrentUser | undefined;
  readonly signInSession: SignInSession | undefined;
  /** True after a failure loading the session or the user that a retry can fix; the account stays signed in. */
  readonly sessionUnavailable: boolean;
  readonly retrySession: () => void;
  readonly localData: AuthenticatedLocalData;
  /** The open local partition, once it belongs to the confirmed user. */
  readonly partition: CachePartition | undefined;
  /** Why the provider refused the sign-in, until the next one starts. */
  readonly signInRefusal: SignInRefusal | undefined;
  readonly signIn: (request?: SignInRequest) => Promise<void>;
  readonly signOut: () => Promise<void>;
  /** True while `signOut` waits for the server, which can take most of a minute. */
  readonly signingOut: boolean;
  readonly markSignedOut: () => void;
}

/** Reports the error to telemetry and returns the text to show instead. */
function reportedMessage(cause: unknown, message: string): string {
  void telemetry.captureError(cause, { componentName: 'AuthSession' });
  return message;
}

function signInFailure(cause: unknown): string {
  return cause instanceof OidcError && cause.code === 'token_exchange_failed'
    ? settingsCopy[catalogLanguage()].signInStopped
    : safeAuthErrorMessage(cause);
}

type CallbackProgress = Pick<AuthSession, 'finishingSignIn' | 'openingRegistration'>;

function useSessionEvents(
  endSession: (event: SessionExpiredEvent) => void,
  startSession: () => void,
  setAuthError: (message: string) => void,
): CallbackProgress {
  const [finishingSignIn, setFinishingSignIn] = useState(() => authClient.hasCallback());
  const [opensRegistration] = useState(() => finishingSignIn && authClient.opensRegistration());
  useEffect(() => {
    const unsubscribe = authClient.subscribeSessionExpired(endSession);
    void authClient
      .handleCallback()
      .then((handled) => {
        if (handled) startSession();
      })
      .catch((cause: unknown) => {
        const offersRetry = authClient.hasSession() && isSessionOutage(cause);
        if (!offersRetry && !keepSignInRefusal(cause)) setAuthError(signInFailure(cause));
      })
      .finally(() => {
        setFinishingSignIn(false);
      });
    return unsubscribe;
  }, [endSession, setAuthError, startSession]);
  return { finishingSignIn, openingRegistration: finishingSignIn && opensRegistration };
}

interface SignedInIdentity {
  readonly signInSession: SignInSession | undefined;
  readonly sessionUnavailable: boolean;
}

function useSignInSession(
  authenticated: boolean,
  attempt: number,
  setAuthError: (message: string) => void,
): SignedInIdentity {
  const [signInSession, setSignInSession] = useState<SignInSession>();
  const [sessionUnavailable, setSessionUnavailable] = useState(false);
  useEffect(() => {
    if (!authenticated) {
      return;
    }
    let active = true;
    void authClient
      .session()
      .then((nextSession) => {
        if (!active) return;
        setSessionUnavailable(false);
        setSignInSession(nextSession);
      })
      .catch((cause: unknown) => {
        if (!active) return;
        const failure = sessionFailure(cause);
        if (failure.kind === 'retry') {
          setSessionUnavailable(true);
        } else {
          setAuthError(failure.message);
        }
      });
    return () => {
      active = false;
    };
  }, [attempt, authenticated, setAuthError]);
  return { signInSession, sessionUnavailable };
}

interface ConfirmedUser {
  readonly user: CurrentUser;
  readonly account: TokenAccount | undefined;
}

/** Lets a later start of the app find the local data of this user when the server erased the profile. */
async function accountOf(user: CurrentUser): Promise<TokenAccount | undefined> {
  const token = await ignoreFailure(
    authClient.accessToken(),
    'the user is confirmed, only the note about the account is missing',
  );
  const account = token === undefined ? undefined : unverifiedTokenAccount(token);
  return account?.subject === user.subject ? account : undefined;
}

async function confirmedUser(): Promise<ConfirmedUser> {
  const user = await currentUser();
  return { user, account: await accountOf(user) };
}

/** Loads the user and returns whether that failed. */
function useCurrentUser(
  authenticated: boolean,
  attempt: number,
  setConfirmed: (confirmed: ConfirmedUser) => void,
): boolean {
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (!authenticated) {
      return;
    }
    let active = true;
    const confirm = confirmApiSession();
    void confirmedUser()
      .then((next) => {
        if (!active || !confirm(next.user.id)) return;
        setFailed(false);
        setConfirmed(next);
      })
      .catch((cause: unknown) => {
        if (!active) return;
        void telemetry.captureError(cause, { componentName: 'AuthSession' });
        setFailed(true);
      });
    return () => {
      active = false;
    };
  }, [attempt, authenticated, setConfirmed]);
  return failed;
}

/** Counts the loads of the account, so a retry or another account starts a new one. */
function useAccountLoads(setConfirmed: (confirmed: undefined) => void) {
  const [attempt, setAttempt] = useState(0);
  const retrySession = useCallback((): void => {
    setAttempt((current) => current + 1);
  }, []);
  const loadNextAccount = useCallback((): void => {
    endApiSession();
    setConfirmed(undefined);
    retrySession();
  }, [retrySession, setConfirmed]);
  return { attempt, retrySession, loadNextAccount };
}

/** Identifies the user for analytics once the server confirms the partition's subject. */
function useSyncAdoption(
  partition: CachePartition | undefined,
  user: CurrentUser | undefined,
  blockIdentityMismatch: AuthenticatedLocalData['blockIdentityMismatch'],
  setAuthError: (message: string) => void,
): void {
  useEffect(() => {
    if (partition === undefined || user === undefined) return;
    void recheckServerSubjectBeforeSyncAdoption({
      partitionSubject: partition.subject,
      tokenSubject: apiSessionSubject,
      readServerSubject: () => Promise.resolve(user.id),
      adopt: () => {
        analytics.identify(user.id);
      },
    }).catch((cause: unknown) => {
      if (isPersistenceIdentityMismatchError(cause)) {
        void blockIdentityMismatch(partition.subject, cause).catch(() => {
          setAuthError('Could not safely close local account data.');
        });
      }
    });
  }, [blockIdentityMismatch, partition, setAuthError, user]);
}

function partitionOf(
  { state }: AuthenticatedLocalData,
  user: CurrentUser | undefined,
): CachePartition | undefined {
  return state.status === 'ready' && state.partition.subject === user?.id
    ? state.partition
    : undefined;
}

function useSignInActions(
  setAuthError: (message: string | undefined) => void,
  localData: AuthenticatedLocalData,
  endAccount: () => void,
) {
  const [endedSinceSignOut, setEndedSinceSignOut] = useState(false);
  const markSignedOut = useCallback((): void => {
    endAccount();
    setEndedSinceSignOut(true);
  }, [endAccount]);
  const onSignedOut = async (): Promise<void> => {
    markSignedOut();
    try {
      await localData.clear();
    } catch (cause) {
      setAuthError(reportedMessage(cause, 'Could not close local account data.'));
    }
  };
  const { runAsync, state, reset } = useAsyncAction(() => authClient.signOut({ onSignedOut }));
  const signOutFailed = state.status === 'failed' && !endedSinceSignOut;
  const actions: Pick<AuthSession, 'signIn' | 'signOut' | 'signingOut'> = {
    signingOut: state.status === 'running',
    signIn: async ({ entry = 'login' } = {}) => {
      setAuthError(undefined);
      forgetSignInRefusal();
      reset();
      try {
        await authClient.signIn({ entry });
      } catch (cause) {
        setAuthError(reportedMessage(cause, 'Could not open sign-in. Try again.'));
      }
    },
    signOut: async () => {
      setAuthError(undefined);
      forgetSignInRefusal();
      const outcome = await runAsync();
      if (outcome.status === 'failed') {
        setEndedSinceSignOut(false);
        void telemetry.captureError(outcome.error, { componentName: 'AuthSession' });
      }
    },
  };
  return { actions, signOutFailed, forgetSignOut: reset, markSignedOut };
}

/** Another tab can clear the session while the server does not answer, so the text follows the state. */
function useSignOutFailure(signOutFailed: boolean, authenticated: boolean): string | undefined {
  const copy = settingsCopy[useLanguage()];
  if (!signOutFailed) return undefined;
  return authenticated ? copy.signOutFailed : copy.signOutUnconfirmed;
}

/** Sign-in state, the confirmed user and their local data partition. */
export function useAuthSession(queryClient: QueryClient): AuthSession {
  const [hasSession, setHasSession] = useState(authClient.hasSession());
  const [expired, setExpired] = useState<SessionExpiredEvent>();
  const sessionExpiredReason = expired?.reason;
  const [authError, setAuthError] = useState<string>();
  const [confirmed, setConfirmed] = useState<ConfirmedUser>();
  const user = confirmed?.user;
  const { attempt, retrySession, loadNextAccount } = useAccountLoads(setConfirmed);
  const localData = useAuthenticatedLocalData(
    {
      profileId: user?.id,
      sessionExpiredReason,
      account: confirmed?.account,
      erased: expired?.erased,
      client: authClient,
    },
    queryClient,
  );
  const endAccount = useCallback((): void => {
    endApiSession();
    setHasSession(false);
    setConfirmed(undefined);
  }, []);
  const { actions, signOutFailed, forgetSignOut, markSignedOut } = useSignInActions(
    setAuthError,
    localData,
    endAccount,
  );
  const endSession = useCallback(
    (event: SessionExpiredEvent): void => {
      if (event.reason !== 'refresh_rejected') forgetSignInRefusal();
      if (event.reason === 'account_changed') {
        forgetSignOut();
        setAuthError(undefined);
        loadNextAccount();
        return;
      }
      setExpired(event);
      markSignedOut();
    },
    [forgetSignOut, loadNextAccount, markSignedOut],
  );
  const startSession = useCallback((): void => {
    forgetSignInRefusal();
    setExpired(undefined);
    setHasSession(true);
    loadNextAccount();
  }, [loadNextAccount]);
  const callbackProgress = useSessionEvents(endSession, startSession, setAuthError);
  const authenticated = hasSession && !callbackProgress.finishingSignIn;
  const signOutFailure = useSignOutFailure(signOutFailed, authenticated);
  const { signInSession, sessionUnavailable } = useSignInSession(
    authenticated,
    attempt,
    setAuthError,
  );
  const userUnavailable = useCurrentUser(authenticated, attempt, setConfirmed);
  const partition = expired === undefined ? partitionOf(localData, user) : undefined;
  useSyncAdoption(partition, user, localData.blockIdentityMismatch, setAuthError);
  return {
    authenticated,
    sessionExpiredReason,
    ...callbackProgress,
    signInRefusal: useSignInRefusal(),
    authError: authError ?? signOutFailure,
    setAuthError,
    user,
    signInSession,
    sessionUnavailable: authenticated && (sessionUnavailable || userUnavailable),
    retrySession,
    localData,
    partition,
    markSignedOut,
    ...actions,
  };
}
