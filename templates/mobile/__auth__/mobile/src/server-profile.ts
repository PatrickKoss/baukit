import { useCallback, useEffect, useState } from 'react';
import {
  isApiError,
  isApiUnavailableError,
  isHttpError,
  isNetworkError,
} from '@baukit/api-runtime';
import { fullJitterBackoffMs } from '@baukit/api-runtime/backoff';
import { PersistenceIdentityMismatchError } from '@baukit/data-contracts';

import { currentUser, type CurrentUser } from './api';
import { confirmApiSession } from './api-session';

const TEMPORARY_STATUSES = new Set([429, 502, 503, 504]);
/** Half of the wait is fixed and half is random, so the waits grow from 1 s to 30 s. */
const HALF_WAIT = { baseDelayMs: 1_000, maxDelayMs: 15_000 };

interface ServerProfileState {
  readonly accessToken?: string;
  readonly subject?: string;
  readonly profile?: CurrentUser;
  readonly error?: Error;
}

export interface ServerProfile extends Pick<ServerProfileState, 'profile' | 'error'> {
  readonly retry: () => void;
}

function isTemporary(cause: unknown): boolean {
  if (isApiError(cause) || isHttpError(cause)) return TEMPORARY_STATUSES.has(cause.status);
  return isApiUnavailableError(cause) || (isNetworkError(cause) && !cause.aborted);
}

/** The wait before the next read, never shorter than the `retryAt` of the failure. */
function retryDelayMs(cause: unknown, failures: number): number {
  const fixed = fullJitterBackoffMs(failures, { ...HALF_WAIT, random: () => 1 });
  const backoff = fixed + fullJitterBackoffMs(failures, HALF_WAIT);
  return isApiUnavailableError(cause) ? Math.max(backoff, cause.retryAt - Date.now()) : backoff;
}

/**
 * Reads the server profile of the signed-in account. After a temporary failure it reads again by
 * itself and keeps the error until a read succeeds. `retry` reads at once.
 */
export function useServerProfile(
  accessToken: string | undefined,
  subject: string | undefined,
): ServerProfile {
  const [state, setState] = useState<ServerProfileState>({});
  const [attempt, setAttempt] = useState(0);
  const retry = useCallback(() => {
    setAttempt((previous) => previous + 1);
  }, []);
  useEffect(() => {
    if (accessToken === undefined || subject === undefined) return;
    let active = true;
    let failures = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const accept = (profile: CurrentUser) => {
      if (!active) return;
      if (profile.subject !== subject) {
        setState({ accessToken, subject, error: new PersistenceIdentityMismatchError() });
        return;
      }
      confirmApiSession({ accessToken, profileId: profile.id });
      setState({ accessToken, subject, profile });
    };
    const reject = (cause: unknown) => {
      if (!active) return;
      const error =
        cause instanceof Error ? cause : new Error('Could not confirm the server profile.');
      setState({ accessToken, subject, error });
      if (!isTemporary(cause)) return;
      timer = setTimeout(confirm, retryDelayMs(cause, failures));
      failures += 1;
    };
    const confirm = () => {
      void currentUser().then(accept, reject);
    };
    confirm();
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [accessToken, attempt, subject]);
  return accessToken === undefined || state.accessToken !== accessToken || state.subject !== subject
    ? { retry }
    : { ...state, retry };
}
