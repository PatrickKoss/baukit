import type { LoginEntry } from './login-options.js';

const MS_PER_SECOND = 1000;

/** What an authorization request asks of the provider about the authentication of the person. */
export interface AuthorizationDemand {
  readonly prompt?: 'login' | 'create' | 'none';
  /** Seconds. The provider asks for the password when the last authentication is older. */
  readonly maxAge?: number;
}

/** Accepts only an authentication since `moment`, and always asks when the clock went back. */
export function authenticatedSince(moment: number, now: number): AuthorizationDemand {
  return now < moment ? { prompt: 'login' } : { maxAge: Math.ceil((now - moment) / MS_PER_SECOND) };
}

/**
 * The demand of a sign-in that starts again because another tab finished it. An account made since then
 * goes through without a page of the provider. An older session does not count as the new account.
 */
export function repeatedDemand(
  entry: LoginEntry | undefined,
  isFreshLoginRequired: boolean,
  startedAt: number,
  now: number,
): AuthorizationDemand {
  if (entry === 'register') return { prompt: 'none', ...authenticatedSince(startedAt, now) };
  return isFreshLoginRequired ? authenticatedSince(startedAt, now) : {};
}

export function demandAuthentication(url: URL, { prompt, maxAge }: AuthorizationDemand): URL {
  const demanding = new URL(url);
  if (prompt !== undefined) demanding.searchParams.set('prompt', prompt);
  if (maxAge !== undefined) demanding.searchParams.set('max_age', String(maxAge));
  return demanding;
}
