import { isRecord } from '@baukit/type-guards';

const UNAUTHORIZED = 401;
const NOT_FOUND = 404;

/** https://clerk.com/docs/guides/development/errors/frontend-api */
const SIGNED_OUT_CODES: ReadonlySet<unknown> = new Set([
  'authentication_invalid',
  'client_not_found',
  'signed_out',
]);

function clerkErrorCodes(cause: unknown, status: number): readonly unknown[] {
  if (!isRecord(cause) || cause['clerkError'] !== true || cause['status'] !== status) return [];
  const errors = cause['errors'];
  return Array.isArray(errors)
    ? errors.map((error: unknown) => (isRecord(error) ? error['code'] : undefined))
    : [];
}

/**
 * Whether Clerk itself says that the person is signed out. A status alone proves nothing, because a
 * firewall or the login page of a network can answer 401 and 403 in front of Clerk.
 */
export function isClerkSignedOutError(cause: unknown): boolean {
  return clerkErrorCodes(cause, UNAUTHORIZED).some((code) => SIGNED_OUT_CODES.has(code));
}

/** Like `isClerkSignedOutError`, for a token request, where 404 means that the session is gone. */
export function isClerkSessionRefusal(cause: unknown): boolean {
  return (
    isClerkSignedOutError(cause) || clerkErrorCodes(cause, NOT_FOUND).includes('resource_not_found')
  );
}
