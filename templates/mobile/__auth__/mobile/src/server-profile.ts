import { useCallback, useEffect, useRef, useState } from 'react';
import {
  forgetConfirmation,
  SAVED_PROFILE_WAIT_MS,
  ServerProfileConfirmation,
  ServerProfileSession,
  type ServerProfileState,
} from '@baukit/auth-native/server-profile';
import { PersistenceIdentityMismatchError } from '@baukit/data-contracts';

import { currentUser, type CurrentUser } from './api';
import { confirmApiSession } from './api-session';
import { authStorage } from './auth-storage';
import { useNextAccount } from './next-account';
import { PRODUCT_NAME } from './product';

const confirmation = new ServerProfileConfirmation(
  authStorage,
  `${PRODUCT_NAME}.confirmed-profile.v1`,
);

/** `profileId` without `profile` comes from the device. The server has not answered yet. */
export interface ServerProfile extends ServerProfileState<CurrentUser> {
  readonly retry: () => void;
}

interface AccountState extends ServerProfileState<CurrentUser> {
  readonly subject?: string;
}

function forgetProfile(): void {
  forgetConfirmation(confirmation);
}

/**
 * Finds out which profile belongs to the signed-in account. Without an answer of the server it opens
 * the profile that this device confirmed earlier for the same account, and keeps asking. `retry` is
 * for a press and asks at once. `authReady` says that the sign-in was restored, so that no account
 * means signed out.
 */
export function useServerProfile(
  accessToken: string | undefined,
  subject: string | undefined,
  authReady: boolean,
): ServerProfile {
  const [startedAt] = useState(() => performance.now());
  const [state, setState] = useState<AccountState>({});
  const account = useRef<ServerProfileSession<CurrentUser>>(undefined);
  const isSignedOut = authReady && subject === undefined;
  useEffect(() => {
    if (isSignedOut) forgetProfile();
  }, [isSignedOut]);
  useNextAccount(subject, forgetProfile);
  useEffect(() => {
    if (subject === undefined) return;
    const session = new ServerProfileSession({
      subject,
      read: currentUser,
      confirmation,
      subjectMismatch: () => new PersistenceIdentityMismatchError(),
      onChange: (next) => {
        setState({ ...next, subject });
      },
      savedProfileWaitMs: Math.max(0, SAVED_PROFILE_WAIT_MS - (performance.now() - startedAt)),
    });
    account.current = session;
    return () => {
      session.stop();
      setState({});
    };
  }, [startedAt, subject]);
  const confirm = useCallback(
    ({ id }: CurrentUser) => {
      if (accessToken !== undefined) confirmApiSession({ accessToken, profileId: id });
    },
    [accessToken],
  );
  const retry = useCallback(() => {
    account.current?.ask(confirm, { passNetworkHold: true });
  }, [confirm]);
  useEffect(() => {
    if (accessToken === undefined || subject === undefined) return;
    account.current?.dropError();
    account.current?.ask(confirm);
  }, [accessToken, confirm, subject]);
  if (accessToken === undefined || state.subject !== subject) return { retry };
  return { ...state, retry };
}
