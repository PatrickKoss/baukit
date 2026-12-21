import type { ErasedProfile } from '@baukit/api-runtime';

export type {
  ClearSessionOptions,
  ErasedProfile,
  TokenAccount as SessionAccount,
} from '@baukit/api-runtime';

/**
 * `account_changed` ends the previous account's session in this tab. Another account is already signed
 * in, so `getAccessToken()` resolves its token.
 */
export type SessionExpiredReason =
  'refresh_rejected' | 'signed_out' | 'profile_erased' | 'account_changed';

export interface LogoutOptions {
  /**
   * `false` ends only the backend session and leaves the IdP session open, so the caller keeps
   * control and can start a fresh login, as an account switch does. Defaults to `true`.
   */
  readonly endIdpSession?: boolean;
  /**
   * Runs after the session ended and before the page leaves for the sign-out page. Close the
   * account's local data here, not before `logout()`: when the logout fails, the account is still
   * signed in and this does not run.
   */
  readonly onSignedOut?: () => void | Promise<void>;
}

export interface SessionExpiredEvent {
  readonly type: 'session-expired';
  readonly reason: SessionExpiredReason;
  /** What `clearSession` got. Only with the reason `profile_erased`. */
  readonly erased?: ErasedProfile;
}

export type SessionExpiredListener = (event: SessionExpiredEvent) => void;

export function sessionExpiredEvent(
  reason: SessionExpiredReason,
  erased?: ErasedProfile,
): SessionExpiredEvent {
  return { type: 'session-expired', reason, ...(erased === undefined ? {} : { erased }) };
}
