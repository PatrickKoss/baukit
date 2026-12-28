import { OidcError } from '@baukit/api-runtime/oidc-error';

import { localExpiry, type IssuedSession, type MemoryToken } from './browser-session-support.js';

/** The session with its expiry in local time. */
export function localSession(issued: IssuedSession, now: number): IssuedSession {
  const { accessToken, subject } = issued;
  return { accessToken, expiresAt: localExpiry(issued, now), subject };
}

export function memoryToken(session: IssuedSession, receivedAt: number): MemoryToken {
  const { accessToken, expiresAt, subject } = session;
  return { accessToken, expiresAt, subject, receivedAt };
}

export function isFreshToken(token: MemoryToken, now: number, leewayMs: number): boolean {
  const window = Math.min(leewayMs, (token.expiresAt - token.receivedAt) / 2);
  return token.expiresAt > now + window;
}

/** Keeps a still-valid token through a retryable refresh failure. */
export function unexpiredTokenOr(
  failure: unknown,
  token: MemoryToken | undefined,
  now: number,
): string {
  const isRetryable = failure instanceof OidcError && failure.retryable;
  if (isRetryable && token !== undefined && token.expiresAt > now) return token.accessToken;
  throw failure;
}
