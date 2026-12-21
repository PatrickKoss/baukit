import { ignoreFailure } from '@baukit/async';
import { useCallback, useEffect, useRef, useSyncExternalStore } from 'react';

import { PersistenceIdentityMismatchError } from './identity-error.js';
import type {
  ClosableScopedPersistence,
  ScopedPersistenceLifecycle,
  ScopedPersistenceLifecycleState,
} from './scoped-lifecycle.js';

/** Why the auth client ended the session. */
export type SessionEndReason =
  'refresh_rejected' | 'refresh_unavailable' | 'signed_out' | 'profile_erased' | 'account_changed';

export interface PersistenceSession {
  /** The server profile that owns the data, once the server confirmed it. */
  readonly profileId: string | undefined;
  readonly sessionExpiredReason: SessionEndReason | undefined;
  /**
   * Names the signed-in account before its profile is confirmed, such as the subject of the token.
   * `profile_erased` erases the last confirmed profile. A new key forgets that profile, so the erasure
   * of the next account keeps the data of the one before. Leave it unset while nobody is signed in.
   */
  readonly accountKey?: string | undefined;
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
  { profileId, sessionExpiredReason }: PersistenceSession,
  expiredProfileId: string | undefined,
): Promise<unknown> {
  if (sessionExpiredReason === undefined) {
    return profileId === undefined ? lifecycle.clear() : lifecycle.selectSubject(profileId);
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

/** Opens, closes and erases the profile's partition as the session changes. */
export function useSessionPersistence<TPersistence extends ClosableScopedPersistence>(
  lifecycle: ScopedPersistenceLifecycle<TPersistence>,
  { profileId, sessionExpiredReason, accountKey }: PersistenceSession,
): SessionPersistence<TPersistence> {
  const subscribe = useCallback(
    (listener: () => void) => lifecycle.subscribe(listener),
    [lifecycle],
  );
  const readState = (): ScopedPersistenceLifecycleState<TPersistence> => lifecycle.state;
  const state = useSyncExternalStore(subscribe, readState, readState);
  const selectedProfileId = sessionExpiredReason === undefined ? profileId : undefined;
  const lastProfileId = useRef<string | undefined>(undefined);
  const lastAccountKey = useRef<string | undefined>(undefined);
  useEffect(() => {
    if (accountKey !== undefined && accountKey !== lastAccountKey.current) {
      lastAccountKey.current = accountKey;
      lastProfileId.current = undefined;
    }
    if (profileId !== undefined) lastProfileId.current = profileId;
  }, [accountKey, profileId]);

  useEffect(() => {
    const session = { profileId: selectedProfileId, sessionExpiredReason };
    void ignoreFailure(
      followSession(lifecycle, session, lastProfileId.current),
      'the lifecycle state shows the failure',
    );
  }, [lifecycle, selectedProfileId, sessionExpiredReason]);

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
