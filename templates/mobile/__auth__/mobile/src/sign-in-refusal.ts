import { useCallback } from 'react';
import { useAsyncAction } from '@baukit/async/react';
import {
  OidcError,
  type AuthorizationFailureReason,
  type SignInOptions,
} from '@baukit/auth-native';

import { SIGN_IN } from './product';
import { SignInStoppedError, type SignInClient } from './sign-in/port';

export type SignInEntry = NonNullable<SignInOptions['entry']>;

export interface SignInRefusal {
  readonly reason: AuthorizationFailureReason;
  /** `register` when the sign-out leads to the registration form. */
  readonly entryAfterSignOut: SignInEntry;
  /** Ends the session at the provider and opens the form of `entryAfterSignOut` after that. */
  readonly signOutAndRestart: (options?: Omit<SignInOptions, 'entry'>) => Promise<void>;
  readonly signingOut: boolean;
  readonly signOutFailed: boolean;
}

/** Why the provider refused, or `undefined` for every other failure. */
export function refusalReason(cause: unknown): AuthorizationFailureReason | undefined {
  if (cause instanceof SignInStoppedError) return cause.refusal;
  if (!(cause instanceof OidcError) || cause.code !== 'authorization_failed') return undefined;
  return cause.reason ?? 'other';
}

/** Resolves whether the page is leaving for the provider, which opens the form by itself. */
async function endProviderSession(client: SignInClient, options: SignInOptions): Promise<boolean> {
  if (client.signOutThenSignIn !== undefined) {
    await client.signOutThenSignIn(options);
    return true;
  }
  const { providerLogout } = await client.signOut();
  if (providerLogout === 'failed') throw new Error('The provider did not end its session.');
  return false;
}

export function useSignInRefusal(
  reason: AuthorizationFailureReason | undefined,
  client: SignInClient,
  signIn: (options: SignInOptions) => Promise<unknown>,
): SignInRefusal | undefined {
  const entryAfterSignOut =
    reason === 'already_signed_in' && SIGN_IN.openRegistration ? 'register' : 'login';
  const { runAsync, state } = useAsyncAction(
    useCallback((options: SignInOptions) => endProviderSession(client, options), [client]),
  );
  const signOutAndRestart = useCallback(
    async (options: Omit<SignInOptions, 'entry'> = {}): Promise<void> => {
      const next = { ...options, entry: entryAfterSignOut } as const;
      const outcome = await runAsync(next);
      if (outcome.status === 'done' && !outcome.value) await signIn(next);
    },
    [entryAfterSignOut, runAsync, signIn],
  );
  if (reason === undefined) return undefined;
  return {
    reason,
    entryAfterSignOut,
    signOutAndRestart,
    signingOut: state.status === 'running',
    signOutFailed: state.status === 'failed',
  };
}
