/**
 * `account_changed` ends the previous account's session in this tab. Another account is already signed
 * in, so `getAccessToken()` resolves its token.
 */
export type SessionExpiredReason =
  'refresh_rejected' | 'signed_out' | 'profile_erased' | 'account_changed';

/** The account of a token, as `unverifiedTokenAccount` from `@baukit/api-runtime` reads it. */
export interface SessionAccount {
  readonly issuer: string;
  readonly subject: string;
  /** `iat` of the token, in seconds. */
  readonly tokenIssuedAt: number;
  readonly tokenId: string;
  readonly sessionId?: string | undefined;
}

/** The profile that the server erased, as the refused request knew it. */
export interface ErasedProfile {
  readonly profileId?: string | undefined;
  readonly account?: SessionAccount | undefined;
}

export interface ClearSessionOptions {
  readonly reason?: 'profile_erased';
  /** Reaches the listeners with the reason `profile_erased`, so they erase this profile only. */
  readonly erased?: ErasedProfile | undefined;
}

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
