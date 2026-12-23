import { useSyncExternalStore } from 'react';
import { useAsyncAction } from '@baukit/async/react';
import { OidcError, type AuthorizationFailureReason, type LoginEntry } from '@baukit/auth-web';

import { authClient } from './auth';
import { SIGN_IN } from './product';

export interface SignInRefusal {
  readonly reason: AuthorizationFailureReason;
  /** `register` when the sign-out leads to the registration form. */
  readonly entryAfterSignOut: LoginEntry;
  /** Ends the session at the provider and opens the form of `entryAfterSignOut` after that. */
  readonly signOutAndRestart: () => void;
  readonly signingOut: boolean;
  readonly signOutFailed: boolean;
}

let lastReason: AuthorizationFailureReason | undefined;
const listeners = new Set<() => void>();

function setReason(reason: AuthorizationFailureReason | undefined): void {
  lastReason = reason;
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function forgetSignInRefusal(): void {
  setReason(undefined);
}

/** Keeps the reason when the provider refused the sign-in, and returns whether it did. */
export function keepSignInRefusal(cause: unknown): boolean {
  if (!(cause instanceof OidcError) || cause.code !== 'authorization_failed') return false;
  setReason(cause.reason ?? 'other');
  return true;
}

/** Why the provider refused the last sign-in. It stays for a new mount, until the next attempt starts. */
export function useSignInRefusal(): SignInRefusal | undefined {
  const reason = useSyncExternalStore(subscribe, () => lastReason);
  const entryAfterSignOut =
    reason === 'already_signed_in' && SIGN_IN.openRegistration ? 'register' : 'login';
  const { run, state } = useAsyncAction(() =>
    authClient.signOut({ endIdpSession: 'always', thenLogin: { entry: entryAfterSignOut } }),
  );
  if (reason === undefined) return undefined;
  return {
    reason,
    entryAfterSignOut,
    signOutAndRestart: run,
    signingOut: state.status === 'running',
    signOutFailed: state.status === 'failed',
  };
}
