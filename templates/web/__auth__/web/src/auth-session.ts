import { useCallback, useEffect, useState } from 'react';
import type { QueryClient } from '@tanstack/react-query';
import { safeAuthErrorMessage, type SessionExpiredReason } from '@baukit/auth-web';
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
  readonly markSignedOut: () => void;
}

/** Reports the error to telemetry and returns the text to show instead. */
function reportedMessage(cause: unknown, message: string): string {
  void telemetry.captureError(cause, { componentName: 'AuthSession' });
  return message;
}

function useSessionEvents(
  endSession: (reason: SessionExpiredReason) => void,
  startSession: () => void,
  setAuthError: (message: string) => void,
): void {
  useEffect(() => {
    const unsubscribe = authClient.subscribeSessionExpired((event) => {
      endSession(event.reason);
    });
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

/** Loads the user and returns whether that failed. */
function useCurrentUser(
  authenticated: boolean,
  attempt: number,
  setUser: (user: CurrentUser) => void,
): boolean {
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (!authenticated) {
      return;
    }
    let active = true;
    const confirm = confirmApiSession();
    void currentUser()
      .then((nextUser) => {
        if (!active || !confirm(nextUser.id)) return;
        setFailed(false);
        setUser(nextUser);
      })
      .catch((cause: unknown) => {
        if (!active) return;
        void telemetry.captureError(cause, { componentName: 'AuthSession' });
        setFailed(true);
      });
    return () => {
      active = false;
    };
  }, [attempt, authenticated, setUser]);
  return failed;
}

/**
 * Counts the loads of the account, so a retry or another account starts a new one, and the accounts,
 * so an erasure before the next user is confirmed keeps the local data of the one before.
 */
function useAccountLoads(setUser: (user: undefined) => void) {
  const [attempt, setAttempt] = useState(0);
  const [accounts, setAccounts] = useState(0);
  const retrySession = useCallback((): void => {
    setAttempt((current) => current + 1);
  }, []);
  const loadNextAccount = useCallback((): void => {
    endApiSession();
    setUser(undefined);
    setAccounts((current) => current + 1);
    retrySession();
  }, [retrySession, setUser]);
  return { attempt, accountKey: String(accounts), retrySession, loadNextAccount };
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

/** Sign-in state, the confirmed user and their local data partition. */
export function useAuthSession(queryClient: QueryClient): AuthSession {
  const [authenticated, setAuthenticated] = useState(authClient.hasSession());
  const [sessionExpiredReason, setSessionExpiredReason] = useState<SessionExpiredReason>();
  const [authError, setAuthError] = useState<string>();
  const [user, setUser] = useState<CurrentUser>();
  const { attempt, accountKey, retrySession, loadNextAccount } = useAccountLoads(setUser);
  const localData = useAuthenticatedLocalData(
    user?.id,
    sessionExpiredReason,
    queryClient,
    accountKey,
  );
  const markSignedOut = useCallback((): void => {
    endApiSession();
    setAuthenticated(false);
    setUser(undefined);
  }, []);
  const endSession = useCallback(
    (reason: SessionExpiredReason): void => {
      if (reason === 'account_changed') {
        loadNextAccount();
        return;
      }
      setSessionExpiredReason(reason);
      markSignedOut();
    },
    [loadNextAccount, markSignedOut],
  );
  const startSession = useCallback((): void => {
    setSessionExpiredReason(undefined);
    setAuthenticated(true);
    loadNextAccount();
  }, [loadNextAccount]);
  useSessionEvents(endSession, startSession, setAuthError);
  const { signInSession, sessionUnavailable } = useSignInSession(
    authenticated,
    attempt,
    setAuthError,
  );
  const userUnavailable = useCurrentUser(authenticated, attempt, setUser);
  const partition =
    localData.state.status === 'ready' &&
    localData.state.partition.subject === user?.id &&
    sessionExpiredReason === undefined
      ? localData.state.partition
      : undefined;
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
      try {
        await localData.clear();
        markSignedOut();
        await authClient.signOut();
      } catch (cause) {
        setAuthError(reportedMessage(cause, 'Could not close local account data.'));
      }
    },
  };
}
