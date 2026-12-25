import { isTerminalRefreshError, OidcError } from '@baukit/auth-native';

import type { SignInOutcome } from './sign-in/port';

/** Why a sign-in, a renewal or a sign-out failed. Each one is the key of a text in `settings/copy.ts`. */
export type AuthFailure =
  'sessionNotRenewed' | 'signInFailed' | 'signInUnreachable' | 'signOutFailed';

/** Tells why a sign-in or a renewal failed. */
export function authFailure(cause: unknown): AuthFailure {
  if (!(cause instanceof OidcError)) return 'signInFailed';
  if (cause.code === 'refresh_failed') return 'sessionNotRenewed';
  return cause.code === 'discovery_failed' ? 'signInUnreachable' : 'signInFailed';
}

/** Converts observable cancellation into non-error copy suitable for a live region. */
export function signInFeedback(result: SignInOutcome): string | undefined {
  return result.status === 'cancelled' ? 'Sign in cancelled. You can try again.' : undefined;
}

/** A renewal failure reaches the UI once it is terminal or the current token has expired. */
export function shouldReportRenewalError(cause: unknown, expiresAt: number, now: number): boolean {
  return isTerminalRefreshError(cause) || now >= expiresAt;
}
