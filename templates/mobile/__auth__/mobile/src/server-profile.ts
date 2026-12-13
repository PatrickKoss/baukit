import { useCallback, useEffect, useState } from 'react';
import { PersistenceIdentityMismatchError } from '@baukit/data-contracts';

import { currentUser, type CurrentUser } from './api';

interface ServerProfileState {
  readonly accessToken?: string;
  readonly subject?: string;
  readonly profile?: CurrentUser;
  readonly error?: Error;
}

export interface ServerProfile extends Pick<ServerProfileState, 'profile' | 'error'> {
  readonly retry: () => void;
}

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
    void currentUser().then(
      (profile) => {
        if (!active) return;
        if (profile.subject !== subject) {
          setState({ accessToken, subject, error: new PersistenceIdentityMismatchError() });
          return;
        }
        setState({ accessToken, subject, profile });
      },
      (cause: unknown) => {
        if (active)
          setState({
            accessToken,
            subject,
            error:
              cause instanceof Error ? cause : new Error('Could not confirm the server profile.'),
          });
      },
    );
    return () => {
      active = false;
    };
  }, [accessToken, attempt, subject]);
  return accessToken === undefined || state.accessToken !== accessToken || state.subject !== subject
    ? { retry }
    : { ...state, retry };
}
