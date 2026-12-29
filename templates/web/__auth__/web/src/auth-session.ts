import { useCallback, useEffect, useState } from 'react';
import type { QueryClient } from '@tanstack/react-query';
import {
  unverifiedTokenAccount,
  type ApiRequestInit,
  type TokenAccount,
} from '@baukit/api-runtime';
import { ignoreFailure } from '@baukit/async';
import { useAsyncAction } from '@baukit/async/react';
import type { LoginEntry, SessionExpiredEvent, SessionExpiredReason } from '@baukit/auth-web';
import {
  isPersistenceIdentityMismatchError,
  recheckServerSubjectBeforeSyncAdoption,
} from '@baukit/data-contracts';
import { dropHeldParams } from '@baukit/navigation';

import { analytics } from './analytics';
import { currentUser, telemetry, type CurrentUser } from './api';
import { authClient } from './auth';
import { apiSessionSubject, confirmApiSession, endApiSession } from './api-session';
import type { AppRoute } from './routes';
import { authError, isSessionOutage, sessionFailure, type AuthError } from './session-failure';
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
  /** Asks a signed-in person for the password again, for an action that needs a recent sign-in. */
  readonly freshLogin?: boolean;
  /** The page to open after the sign-in, instead of the current one. */
  readonly returnTo?: AppRoute;
  /** The page with a one-time code that the backend keeps. `useSignInReturn` sets it. */
  readonly returnRoute?: string | null;
}

export interface AuthSession {
  readonly authenticated: boolean;
  readonly sessionExpiredReason: SessionExpiredReason | undefined;
  /** True while the page finishes a sign-in. `authenticated` is false until then. */
  readonly finishingSignIn: boolean;
  /** True while `finishingSignIn` is, when the page leaves for the registration form of the provider. */
  readonly openingRegistration: boolean;
  readonly authError: AuthError | undefined;
  readonly setAuthError: (error: AuthError | undefined) => void;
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
function reported(cause: unknown, text: AuthError['text']): AuthError {
  void telemetry.captureError(cause, { componentName: 'AuthSession' });
  return { text };
}

type CallbackProgress = Pick<AuthSession, 'finishingSignIn' | 'openingRegistration'>;

function useSessionEvents(
  endSession: (event: SessionExpiredEvent) => void,
  startSession: () => void,
  setAuthError: (error: AuthError) => void,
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
        if (!offersRetry && !keepSignInRefusal(cause)) setAuthError(authError(cause));
      })
      .finally(() => {
        setFinishingSignIn(false);
      });
    return unsubscribe;
  }, [endSession, setAuthError, startSession]);
  return { finishingSignIn, openingRegistration: finishingSignIn && opensRegistration };
}

/** A new `load` loads the account again. `account` counts the accounts that this page has loaded. */
interface AccountLoad {
  readonly account: number;
  readonly request: ApiRequestInit;
}

/** State of one account. It is `initial` again at once for the next account, also after a late `set`. */
function useAccountState<T>(account: number, initial: T): [T, (value: T) => void] {
  const [state, setState] = useState({ account, value: initial });
  const set = useCallback(
    (value: T): void => {
      setState({ account, value });
    },
    [account],
  );
  return [state.account === account ? state.value : initial, set];
}

interface SignedInIdentity {
  readonly signInSession: SignInSession | undefined;
  readonly sessionUnavailable: boolean;
}

function useSignInSession(
  authenticated: boolean,
  load: AccountLoad,
  setAuthError: (error: AuthError) => void,
): SignedInIdentity {
  const [signInSession, setSignInSession] = useAccountState<SignInSession | undefined>(
    load.account,
    undefined,
  );
  const [sessionUnavailable, setSessionUnavailable] = useAccountState(load.account, false);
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
          setAuthError(failure.error);
        }
      });
    return () => {
      active = false;
    };
  }, [load, authenticated, setAuthError, setSessionUnavailable, setSignInSession]);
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

async function confirmedUser(request: ApiRequestInit): Promise<ConfirmedUser> {
  const user = await currentUser(request);
  return { user, account: await accountOf(user) };
}

/** Loads the user and returns whether that failed. */
function useCurrentUser(
  authenticated: boolean,
  load: AccountLoad,
  setConfirmed: (confirmed: ConfirmedUser) => void,
): boolean {
  const [failed, setFailed] = useAccountState(load.account, false);
  useEffect(() => {
    if (!authenticated) {
      return;
    }
    let active = true;
    const confirm = confirmApiSession();
    void confirmedUser(load.request)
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
  }, [load, authenticated, setConfirmed, setFailed]);
  return failed;
}

/** Only a press passes the hold after network failures. */
function useAccountLoads(setConfirmed: (confirmed: undefined) => void) {
  const [load, setLoad] = useState<AccountLoad>({ account: 0, request: {} });
  const retrySession = useCallback((): void => {
    setLoad(({ account }) => ({ account, request: { passNetworkHold: true } }));
  }, []);
  const loadNextAccount = useCallback((): void => {
    endApiSession();
    dropHeldParams();
    setConfirmed(undefined);
    setLoad(({ account }) => ({ account: account + 1, request: {} }));
  }, [setConfirmed]);
  return { load, retrySession, loadNextAccount };
}

/** Identifies the user for analytics once the server confirms the partition's subject. */
function useSyncAdoption(
  partition: CachePartition | undefined,
  user: CurrentUser | undefined,
  blockIdentityMismatch: AuthenticatedLocalData['blockIdentityMismatch'],
  setAuthError: (error: AuthError) => void,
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
          setAuthError({ text: 'localDataNotClosed' });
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
  setAuthError: (error: AuthError | undefined) => void,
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
      setAuthError(reported(cause, 'localDataNotClosed'));
    }
  };
  const { runAsync, state, reset } = useAsyncAction(() => authClient.signOut({ onSignedOut }));
  const signOutFailed = state.status === 'failed' && !endedSinceSignOut;
  const actions: Pick<AuthSession, 'signIn' | 'signOut' | 'signingOut'> = {
    signingOut: state.status === 'running',
    signIn: async ({ entry = 'login', freshLogin, returnRoute } = {}) => {
      setAuthError(undefined);
      forgetSignInRefusal();
      reset();
      try {
        await authClient.signIn({
          entry,
          ...(freshLogin === undefined ? {} : { freshLogin }),
          ...(returnRoute === undefined ? {} : { returnRoute }),
        });
      } catch (cause) {
        setAuthError(reported(cause, 'signInNotOpened'));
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
function signOutFailure(signOutFailed: boolean, authenticated: boolean): AuthError | undefined {
  if (!signOutFailed) return undefined;
  return { text: authenticated ? 'signOutFailed' : 'signOutUnconfirmed' };
}

/** Sign-in state, the confirmed user and their local data partition. */
export function useAuthSession(queryClient: QueryClient): AuthSession {
  const [hasSession, setHasSession] = useState(authClient.hasSession());
  const [expired, setExpired] = useState<SessionExpiredEvent>();
  const sessionExpiredReason = expired?.reason;
  const [shownError, setAuthError] = useState<AuthError>();
  const [confirmed, setConfirmed] = useState<ConfirmedUser>();
  const user = confirmed?.user;
  const { load, retrySession, loadNextAccount } = useAccountLoads(setConfirmed);
  const localData = useAuthenticatedLocalData(
    {
      profileId: user?.id,
      profileConfirmed: user !== undefined,
      sessionExpiredReason,
      account: confirmed?.account,
      erased: expired?.erased,
      client: authClient,
    },
    queryClient,
  );
  const endAccount = useCallback((): void => {
    endApiSession();
    dropHeldParams();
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
  const { signInSession, sessionUnavailable } = useSignInSession(authenticated, load, setAuthError);
  const userUnavailable = useCurrentUser(authenticated, load, setConfirmed);
  const partition = expired === undefined ? partitionOf(localData, user) : undefined;
  useSyncAdoption(partition, user, localData.blockIdentityMismatch, setAuthError);
  return {
    authenticated,
    sessionExpiredReason,
    ...callbackProgress,
    signInRefusal: useSignInRefusal(),
    authError: shownError ?? signOutFailure(signOutFailed, authenticated),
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
