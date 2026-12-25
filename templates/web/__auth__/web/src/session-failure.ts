import { OidcError } from '@baukit/auth-web';

/**
 * Why a sign-in, a session or a sign-out failed. `text` is the key of a text in `settings/copy.ts`. It
 * is an object, so a page that shows it without the copy does not compile.
 */
export interface AuthError {
  readonly text:
    | 'localDataNotClosed'
    | 'sessionNotRenewed'
    | 'signInFailed'
    | 'signInNotOpened'
    | 'signInStopped'
    | 'signInUnreachable'
    | 'signOutFailed'
    | 'signOutUnconfirmed';
}

const ERROR_TEXTS: Partial<Record<OidcError['code'], AuthError['text']>> = {
  discovery_failed: 'signInUnreachable',
  refresh_failed: 'sessionNotRenewed',
  token_exchange_failed: 'signInStopped',
};

export function authError(cause: unknown): AuthError {
  if (!(cause instanceof OidcError)) return { text: 'signInFailed' };
  return { text: ERROR_TEXTS[cause.code] ?? 'signInFailed' };
}

export type SessionFailure =
  { readonly kind: 'retry' } | { readonly kind: 'error'; readonly error: AuthError };

/** The page still names an account, and loading its session offers the retry. */
export function isSessionOutage(cause: unknown): boolean {
  return cause instanceof OidcError && cause.code === 'refresh_failed' && cause.retryable;
}

/** A retryable sign-in error keeps the account and offers a retry; anything else is shown. */
export function sessionFailure(cause: unknown): SessionFailure {
  if (cause instanceof OidcError && cause.retryable) {
    return { kind: 'retry' };
  }
  return { kind: 'error', error: authError(cause) };
}
