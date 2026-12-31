import { isRecord } from '@baukit/type-guards';

import type { AuthorizationFailureReason } from './authorization-failure.js';

const SAFE_ERROR_MESSAGES = {
  authorization_failed: 'OIDC authorization failed.',
  callback_state_mismatch: 'OIDC callback state did not match the login transaction.',
  discovery_failed: 'OIDC provider discovery failed.',
  invalid_discovery_document: 'OIDC provider returned invalid discovery metadata.',
  invalid_logout_response: 'The sign-in service returned an invalid sign-out response.',
  invalid_token_response: 'The sign-in service returned an invalid token response.',
  invalid_userinfo_response: 'OIDC UserInfo endpoint returned an invalid response.',
  issuer_mismatch: 'OIDC provider issuer did not match the configured issuer.',
  logout_failed: 'Sign-out failed.',
  pkce_verifier_missing: 'OIDC login did not produce a PKCE verifier.',
  refresh_failed: 'OIDC token refresh failed.',
  storage_failed: 'Secure authentication storage failed.',
  token_exchange_failed: 'OIDC token exchange failed.',
  userinfo_failed: 'OIDC UserInfo request failed.',
} as const;

const UNKNOWN_FAILURE = 'OIDC login failed.';

/** `logout_failed` and `invalid_logout_response` come only from the browser clients, the UserInfo, PKCE and storage codes only from the native ones. */
export type OidcErrorCode = keyof typeof SAFE_ERROR_MESSAGES;

/**
 * An authentication failure whose message is safe to display or log.
 *
 * `instanceof` also accepts an error with the same shape, such as one of another installed copy of
 * this package. An instance that is still under construction counts too, because Babel's ES5 classes
 * check that in the constructor.
 */
export class OidcError extends Error {
  public readonly code: OidcErrorCode;
  public readonly status: number | undefined;
  /** True only when retrying the failed operation may succeed without signing in again. */
  public readonly retryable: boolean;
  /** Why the provider refused the sign-in. Only with the code `authorization_failed`. */
  public readonly reason: AuthorizationFailureReason | undefined;

  public constructor(
    code: OidcErrorCode,
    options: {
      readonly retryable?: boolean;
      readonly status?: number;
      readonly reason?: AuthorizationFailureReason;
      /** Never an error that can quote an answer of the provider, because logs print it. */
      readonly cause?: OidcError | SyntaxError;
    } = {},
  ) {
    super(SAFE_ERROR_MESSAGES[code], options.cause === undefined ? {} : { cause: options.cause });
    this.name = 'OidcError';
    this.code = code;
    this.status = options.status;
    this.retryable = options.retryable ?? false;
    this.reason = options.reason;
  }

  public static override [Symbol.hasInstance](value: unknown): value is OidcError {
    return (
      super[Symbol.hasInstance](value) ||
      (isRecord(value) &&
        value['name'] === 'OidcError' &&
        typeof value['code'] === 'string' &&
        typeof value['retryable'] === 'boolean')
    );
  }
}

/** Returns an allowlisted message without reflecting untrusted error content. */
export function safeAuthErrorMessage(cause: unknown): string {
  if (!(cause instanceof OidcError)) return UNKNOWN_FAILURE;
  return Object.hasOwn(SAFE_ERROR_MESSAGES, cause.code)
    ? SAFE_ERROR_MESSAGES[cause.code]
    : UNKNOWN_FAILURE;
}
