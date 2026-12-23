import type { OidcClient } from './oidc-client.js';

/** How long the page may still show after it asked the browser to leave. */
const LEAVE_TIMEOUT_MS = 10_000;

/** Settles late, so the page keeps showing that the sign-in finishes until the browser left it. */
export async function afterLeaving(): Promise<false> {
  await new Promise((resolve) => setTimeout(resolve, LEAVE_TIMEOUT_MS));
  return false;
}

/**
 * Goes on with a refused sign-in when `continueLogin()` can, and rejects with `cause` otherwise.
 */
export async function continueSignInOrThrow(oidc: OidcClient, cause: unknown): Promise<false> {
  if (!(await oidc.continueLogin())) throw cause;
  return afterLeaving();
}
