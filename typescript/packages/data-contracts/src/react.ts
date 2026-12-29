import { ignoreFailure } from '@baukit/async';
import { useCallback, useEffect, useRef, useSyncExternalStore } from 'react';

import type { ErasedProfileReports } from './erased-profile-reports.js';
import { PersistenceIdentityMismatchError } from './identity-error.js';
import type {
  ClosableScopedPersistence,
  ErasedProfile,
  ScopedPersistenceLifecycleState,
  TokenAccount,
} from './scoped-lifecycle-contracts.js';
import type { ScopedPersistenceLifecycle } from './scoped-lifecycle.js';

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
   * `true` once the server named `profileId` in this run of the app, not when the device remembered it.
   * It ends a deletion of this profile that never reached the server.
   */
  readonly profileConfirmed?: boolean | undefined;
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
  /** Whether closed data of an account is here whose deletion got no answer. Only a sign-out finds it. */
  readonly hasUnansweredErasure: boolean;
  /** For a press. Deletes that data from this device, also changes that the server never got. */
  readonly deleteUnansweredErasures: () => Promise<void>;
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
  lifecycle: Lifecycle,
  erased: ErasedProfile,
  expiredProfileId: string | undefined,
): Promise<unknown> {
  if (namesProfile(erased, expiredProfileId)) {
    return lifecycle.handleProfileErased(expiredProfileId);
  }
  return lifecycle.handleAccountErased(erased);
}

type Lifecycle = ScopedPersistenceLifecycle<ClosableScopedPersistence>;

function useLifecycleValue<TValue>(
  lifecycle: Pick<Lifecycle, 'subscribe'>,
  read: () => TValue,
): TValue {
  const subscribe = useCallback(
    (listener: () => void) => lifecycle.subscribe(listener),
    [lifecycle],
  );
  return useSyncExternalStore(subscribe, read, read);
}

function useUnansweredErasures(
  lifecycle: Lifecycle,
  confirmedProfileId: string | undefined,
): Pick<
  SessionPersistence<ClosableScopedPersistence>,
  'hasUnansweredErasure' | 'deleteUnansweredErasures'
> {
  const hasUnansweredErasure = useLifecycleValue(
    lifecycle,
    () => lifecycle.unansweredErasures.length > 0,
  );
  useEffect(() => {
    if (confirmedProfileId === undefined) return;
    void ignoreFailure(
      lifecycle.confirmProfileExists(confirmedProfileId),
      'the mark stays, and the next start drops it',
    );
  }, [confirmedProfileId, lifecycle]);
  const deleteUnansweredErasures = useCallback(
    () => lifecycle.deleteUnansweredErasures(),
    [lifecycle],
  );
  return { hasUnansweredErasure, deleteUnansweredErasures };
}

function useOtherErasures(
  lifecycle: Lifecycle,
  otherErasures: PersistenceSession['otherErasures'],
): void {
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
}

/** Opens, closes and erases the profile's partition as the session changes. */
export function useSessionPersistence<TPersistence extends ClosableScopedPersistence>(
  lifecycle: ScopedPersistenceLifecycle<TPersistence>,
  {
    profileId,
    sessionExpiredReason,
    profileConfirmed,
    account,
    erased,
    client,
    otherErasures,
  }: PersistenceSession,
): SessionPersistence<TPersistence> {
  const state = useLifecycleValue(lifecycle, () => lifecycle.state);
  const selectedProfileId = sessionExpiredReason === undefined ? profileId : undefined;
  const unanswered = useUnansweredErasures(
    lifecycle,
    profileConfirmed === true ? selectedProfileId : undefined,
  );
  const lastProfileId = useRef<string | undefined>(undefined);
  const accounts = useRef<Pick<PersistenceSession, 'account' | 'erased'>>({});
  useEffect(() => {
    if (profileId !== undefined) lastProfileId.current = profileId;
    accounts.current = { account, erased };
  }, [account, erased, profileId]);

  const erasedByAccount = useRef<readonly ErasedProfile[]>([]);
  useEffect(
    () =>
      client?.subscribeSessionExpired(({ reason, erased: named }) => {
        if (reason !== 'profile_erased' || named === undefined) return;
        if (named.profileId === undefined) {
          erasedByAccount.current = [...erasedByAccount.current, named];
        }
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
    const missed = erasedByAccount.current;
    erasedByAccount.current = [];
    for (const named of missed) {
      void ignoreFailure(
        lifecycle.handleAccountErased(named),
        'failedErasures lists it, and the next transition tries again',
      );
    }
  }, [lifecycle, selectedProfileId, sessionExpiredReason]);

  useOtherErasures(lifecycle, otherErasures);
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
    ...unanswered,
  };
}
