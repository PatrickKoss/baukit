import { ignoreFailure } from '@baukit/async';
import { useCallback, useEffect, useRef, useSyncExternalStore } from 'react';

import type { ErasedProfileReports } from './erased-profile-reports.js';
import { PersistenceIdentityMismatchError } from './identity-error.js';
import type {
  ClosableScopedPersistence,
  ErasedProfile,
  ScopedPersistenceLifecycle,
  ScopedPersistenceLifecycleState,
  TokenAccount,
} from './scoped-lifecycle.js';

/** Why the auth client ended the session. */
export type SessionEndReason =
  'refresh_rejected' | 'refresh_unavailable' | 'signed_out' | 'profile_erased' | 'account_changed';

export interface PersistenceSession {
  /** The server profile that owns the data, once the server confirmed it. */
  readonly profileId: string | undefined;
  readonly sessionExpiredReason: SessionEndReason | undefined;
  /**
   * The account of the token that confirmed `profileId`. Read when `profileId` changes. It lets a later
   * start of the app find the partition when the account is erased. Leave it out when one profile has
   * several logins, or when a login can move to another profile.
   */
  readonly account?: TokenAccount | undefined;
  /**
   * What the session event says about the erased profile. Read when `sessionExpiredReason` changes.
   * Without it `profile_erased` erases the last confirmed profile, whoever was signed in.
   */
  readonly erased?: ErasedProfile | undefined;
  /**
   * Erases profiles that are reported while another account or nobody is signed in. The session stays as
   * it is. Keep the same object between renders.
   */
  readonly otherErasures?: ErasedProfileReports | undefined;
}

export interface SessionPersistence<TPersistence extends ClosableScopedPersistence> {
  /** `ready` only while the open partition belongs to the session's profile. */
  readonly state: ScopedPersistenceLifecycleState<TPersistence>;
  readonly clear: () => Promise<void>;
  /** Erases the active partition. Rejects when another profile is active. */
  readonly erase: (profileId: string) => Promise<void>;
  readonly blockIdentityMismatch: (
    subject: string,
    error: PersistenceIdentityMismatchError,
  ) => Promise<void>;
}

function followSession(
  lifecycle: ScopedPersistenceLifecycle<ClosableScopedPersistence>,
  { profileId, sessionExpiredReason, account, erased }: PersistenceSession,
  expiredProfileId: string | undefined,
): Promise<unknown> {
  if (sessionExpiredReason === undefined) {
    return profileId === undefined
      ? lifecycle.clear()
      : lifecycle.selectSubject(profileId, account);
  }
  if (sessionExpiredReason === 'profile_erased' && erased !== undefined) {
    return eraseNamedProfile(lifecycle, erased, expiredProfileId);
  }
  if (
    sessionExpiredReason === 'signed_out' ||
    sessionExpiredReason === 'account_changed' ||
    expiredProfileId === undefined
  ) {
    return lifecycle.clear();
  }
  return sessionExpiredReason === 'profile_erased'
    ? lifecycle.handleProfileErased(expiredProfileId)
    : lifecycle.handleSessionExpired(expiredProfileId);
}

function eraseNamedProfile(
  lifecycle: ScopedPersistenceLifecycle<ClosableScopedPersistence>,
  erased: ErasedProfile,
  expiredProfileId: string | undefined,
): Promise<unknown> {
  if (expiredProfileId !== undefined && erased.profileId === expiredProfileId) {
    return lifecycle.handleProfileErased(expiredProfileId);
  }
  return Promise.all([lifecycle.clear(), lifecycle.handleAccountErased(erased)]);
}

/** Opens, closes and erases the profile's partition as the session changes. */
export function useSessionPersistence<TPersistence extends ClosableScopedPersistence>(
  lifecycle: ScopedPersistenceLifecycle<TPersistence>,
  { profileId, sessionExpiredReason, account, erased, otherErasures }: PersistenceSession,
): SessionPersistence<TPersistence> {
  const subscribe = useCallback(
    (listener: () => void) => lifecycle.subscribe(listener),
    [lifecycle],
  );
  const readState = (): ScopedPersistenceLifecycleState<TPersistence> => lifecycle.state;
  const state = useSyncExternalStore(subscribe, readState, readState);
  const selectedProfileId = sessionExpiredReason === undefined ? profileId : undefined;
  const lastProfileId = useRef<string | undefined>(undefined);
  const accounts = useRef<Pick<PersistenceSession, 'account' | 'erased'>>({});
  useEffect(() => {
    if (profileId !== undefined) lastProfileId.current = profileId;
    accounts.current = { account, erased };
  }, [account, erased, profileId]);

  useEffect(() => {
    const session = { profileId: selectedProfileId, sessionExpiredReason, ...accounts.current };
    void ignoreFailure(
      followSession(lifecycle, session, lastProfileId.current),
      'the lifecycle state shows the failure',
    );
  }, [lifecycle, selectedProfileId, sessionExpiredReason]);

  useEffect(
    () =>
      otherErasures?.subscribe((other) => {
        void ignoreFailure(
          lifecycle.handleAccountErased(other),
          'failedErasures lists it, and the next transition tries again',
        );
      }),
    [lifecycle, otherErasures],
  );

  const clear = useCallback(() => lifecycle.clear(), [lifecycle]);
  const erase = useCallback(
    async (erasedProfileId: string): Promise<void> => {
      if (lifecycle.current()?.subject !== erasedProfileId) {
        throw new PersistenceIdentityMismatchError();
      }
      await lifecycle.eraseActivePartition();
    },
    [lifecycle],
  );
  const blockIdentityMismatch = useCallback(
    (subject: string, error: PersistenceIdentityMismatchError) =>
      lifecycle.blockIdentityMismatch(subject, error),
    [lifecycle],
  );

  const stale = state.status === 'ready' && state.partition.subject !== selectedProfileId;
  return {
    state: stale ? { status: 'signed-out' } : state,
    clear,
    erase,
    blockIdentityMismatch,
  };
}
