import { useCallback, useEffect, useState } from 'react';
import type { QueryClient } from '@tanstack/react-query';
import { unverifiedTokenAccount, type TokenAccount } from '@baukit/api-runtime';
import { ignoreFailure } from '@baukit/async';
import { useAsyncAction } from '@baukit/async/react';
import {
  safeAuthErrorMessage,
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
import { sessionFailure } from './session-failure';
import {
  useAuthenticatedLocalData,
  type AuthenticatedLocalData,
  type LocalDataState,
} from './local-data';

type CachePartition = Extract<LocalDataState, { status: 'ready' }>['partition'];
import type { SignInSession } from './sign-in/port';

export interface AuthSession {
  readonly authenticated: boolean;
  readonly sessionExpiredReason: SessionExpiredReason | undefined;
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
  readonly signIn: () => Promise<void>;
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

function useSessionEvents(
  endSession: (event: SessionExpiredEvent) => void,
  startSession: () => void,
  setAuthError: (message: string) => void,
): void {
  useEffect(() => {
    const unsubscribe = authClient.subscribeSessionExpired(endSession);
    void authClient
      .handleCallback()
      .then((handled) => {
        if (handled) startSession();
      })
      .catch((cause: unknown) => {
        setAuthError(safeAuthErrorMessage(cause));
      });
    return unsubscribe;
  }, [endSession, setAuthError, startSession]);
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
  onSignedOut: () => Promise<void>,
) {
  const { runAsync, state, reset } = useAsyncAction(() => authClient.signOut({ onSignedOut }));
  const actions: Pick<AuthSession, 'signIn' | 'signOut' | 'signingOut'> = {
    signingOut: state.status === 'running',
    signIn: async () => {
      setAuthError(undefined);
      try {
        await authClient.signIn();
      } catch (cause) {
        setAuthError(reportedMessage(cause, 'Could not open sign-in. Try again.'));
      }
    },
    signOut: async () => {
      setAuthError(undefined);
      const outcome = await runAsync();
      if (outcome.status === 'failed') {
        setAuthError(
          reportedMessage(outcome.error, 'Could not sign out. You are still signed in.'),
        );
      }
    },
  };
  return { actions, forgetSignOut: reset };
}

/** Sign-in state, the confirmed user and their local data partition. */
export function useAuthSession(queryClient: QueryClient): AuthSession {
  const [authenticated, setAuthenticated] = useState(authClient.hasSession());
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
    },
    queryClient,
  );
  const markSignedOut = useCallback((): void => {
    endApiSession();
    setAuthenticated(false);
    setConfirmed(undefined);
  }, []);
  const closeAccount = async (): Promise<void> => {
    markSignedOut();
    try {
      await localData.clear();
    } catch (cause) {
      setAuthError(reportedMessage(cause, 'Could not close local account data.'));
    }
  };
  const { actions, forgetSignOut } = useSignInActions(setAuthError, closeAccount);
  const endSession = useCallback(
    (event: SessionExpiredEvent): void => {
      if (event.reason === 'account_changed') {
        forgetSignOut();
        loadNextAccount();
        return;
      }
      setExpired(event);
      markSignedOut();
    },
    [forgetSignOut, loadNextAccount, markSignedOut],
  );
  const startSession = useCallback((): void => {
    setExpired(undefined);
    setAuthenticated(true);
    loadNextAccount();
  }, [loadNextAccount]);
  useSessionEvents(endSession, startSession, setAuthError);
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
    authError,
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
