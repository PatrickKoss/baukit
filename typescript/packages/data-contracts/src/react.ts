import { ignoreFailure } from '@baukit/async';
import { useCallback, useEffect, useRef, useSyncExternalStore } from 'react';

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

/** The part of a sign-in client that `useSessionPersistence` listens to. */
export interface SessionExpiryClient {
  subscribeSessionExpired(
    listener: (event: {
      readonly reason: SessionEndReason;
      readonly erased?: ErasedProfile | undefined;
    }) => void,
  ): () => void;
}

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
   * Erases the profile that a `profile_erased` event names at once, also when the next session arrives
   * before React renders the end. Keep the same object between renders.
   */
  readonly client?: SessionExpiryClient | undefined;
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
    const closing = namesProfile(erased, expiredProfileId) ? undefined : lifecycle.clear();
    return Promise.all([closing, eraseNamedProfile(lifecycle, erased, expiredProfileId)]);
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

function namesProfile(
  { profileId }: ErasedProfile,
  expiredProfileId: string | undefined,
): expiredProfileId is string {
  return expiredProfileId !== undefined && profileId === expiredProfileId;
}

function eraseNamedProfile(
  lifecycle: ScopedPersistenceLifecycle<ClosableScopedPersistence>,
  erased: ErasedProfile,
  expiredProfileId: string | undefined,
): Promise<unknown> {
  if (namesProfile(erased, expiredProfileId)) {
    return lifecycle.handleProfileErased(expiredProfileId);
  }
  return lifecycle.handleAccountErased(erased);
}

/** Opens, closes and erases the profile's partition as the session changes. */
export function useSessionPersistence<TPersistence extends ClosableScopedPersistence>(
  lifecycle: ScopedPersistenceLifecycle<TPersistence>,
  { profileId, sessionExpiredReason, account, erased, client }: PersistenceSession,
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

  const erasedWhileSelected = useRef<ErasedProfile | undefined>(undefined);
  useEffect(
    () =>
      client?.subscribeSessionExpired(({ reason, erased: named }) => {
        if (reason !== 'profile_erased' || named === undefined) return;
        if (!namesProfile(named, lastProfileId.current)) erasedWhileSelected.current = named;
        void ignoreFailure(
          eraseNamedProfile(lifecycle, named, lastProfileId.current),
          'the lifecycle state shows the failure',
        );
      }),
    [client, lifecycle],
  );

  useEffect(() => {
    const session = { profileId: selectedProfileId, sessionExpiredReason, ...accounts.current };
    void ignoreFailure(
      followSession(lifecycle, session, lastProfileId.current),
      'the lifecycle state shows the failure',
    );
    const missed = erasedWhileSelected.current;
    erasedWhileSelected.current = undefined;
    if (missed === undefined || sessionExpiredReason !== undefined) return;
    void ignoreFailure(
      lifecycle.handleAccountErased(missed),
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
