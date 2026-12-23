import { OidcError, safeAuthErrorMessage } from '@baukit/auth-web';

export type SessionFailure =
  { readonly kind: 'retry' } | { readonly kind: 'error'; readonly message: string };

/** The page still names an account, and loading its session offers the retry. */
export function isSessionOutage(cause: unknown): boolean {
  return cause instanceof OidcError && cause.code === 'refresh_failed' && cause.retryable;
}

/** A retryable sign-in error keeps the account and offers a retry; anything else is shown. */
export function sessionFailure(cause: unknown): SessionFailure {
  if (cause instanceof OidcError && cause.retryable) {
    return { kind: 'retry' };
  }
  return { kind: 'error', message: safeAuthErrorMessage(cause) };
}
