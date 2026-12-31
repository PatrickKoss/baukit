import type { ErasedProfile } from '@baukit/api-runtime';

import type { LoginOptions } from './login-options.js';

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
   * control and can start a fresh login, as an account switch does. Defaults to `true`, which opens
   * the sign-out page of the provider when the backend names one. `'always'` opens it also when the
   * backend had no session, for a person whom only the provider still knows. The provider then asks
   * for a confirmation.
   */
  readonly endIdpSession?: boolean | 'always';
  /**
   * Starts this sign-in after the sign-out page of the provider, or at once when the page does not
   * open. `handleCallback()` starts it when the page comes back. Nothing starts when the person
   * leaves the sign-out page another way.
   */
  readonly thenLogin?: LoginOptions;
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

export function tell<TEvent>(listener: (event: TEvent) => void, event: TEvent): void {
  try {
    listener(event);
  } catch {
    // Observers cannot change the terminal unauthenticated result.
  }
}

export class SessionListeners<TEvent = SessionExpiredEvent> {
  private readonly listeners = new Set<(event: TEvent) => void>();

  /** Returns the function that removes the listener. */
  public add(listener: (event: TEvent) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  public notify(event: TEvent): void {
    for (const listener of this.listeners) tell(listener, event);
  }
}
