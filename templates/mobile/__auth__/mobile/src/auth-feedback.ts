import { isTerminalRefreshError, OidcError } from '@baukit/auth-native';

import type { SignInOutcome } from './sign-in/port';

/**
 * The key of a text in `settings/copy.ts`. Show it with `t(text)` from the namespace `settings`. It is
 * an object, so a screen that shows it without `t` does not compile.
 */
interface SettingsText<Key extends string> {
  readonly text: Key;
}

/** Why a sign-in, a renewal or a sign-out failed. */
export type AuthFailure = SettingsText<
  'sessionNotRenewed' | 'signInFailed' | 'signInUnreachable' | 'signOutFailed'
>;

/** What happened to the session that is no failure. */
export type AuthAnnouncement = SettingsText<'sessionExpired' | 'signInCancelled'>;

/** Tells why a sign-in or a renewal failed. */
export function authFailure(cause: unknown): AuthFailure {
  if (!(cause instanceof OidcError)) return { text: 'signInFailed' };
  if (cause.code === 'refresh_failed') return { text: 'sessionNotRenewed' };
  return { text: cause.code === 'discovery_failed' ? 'signInUnreachable' : 'signInFailed' };
}

/** Converts observable cancellation into non-error copy suitable for a live region. */
export function signInFeedback(result: SignInOutcome): AuthAnnouncement | undefined {
  return result.status === 'cancelled' ? { text: 'signInCancelled' } : undefined;
}

/** A renewal failure reaches the UI once it is terminal or the current token has expired. */
export function shouldReportRenewalError(cause: unknown, expiresAt: number, now: number): boolean {
  return isTerminalRefreshError(cause) || now >= expiresAt;
}
