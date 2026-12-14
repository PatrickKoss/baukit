import type { OidcError } from './oidc-errors.js';

/**
 * How long a provider may take to answer, body included. Generous, because a provider that rotated
 * the refresh token just before the abort ends the session at the next refresh.
 */
export const PROVIDER_TIMEOUT_MS = 15_000;

/** Runs a provider request and fails with `timeoutError` when it takes too long. */
export async function withProviderDeadline<T>(
  request: (signal: AbortSignal) => Promise<T>,
  timeoutError: () => OidcError,
): Promise<T> {
  const controller = new AbortController();
  let timer: ReturnType<typeof setTimeout> | undefined;
  const deadline = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => {
      reject(timeoutError());
      controller.abort();
    }, PROVIDER_TIMEOUT_MS);
  });
  try {
    return await Promise.race([request(controller.signal), deadline]);
  } finally {
    clearTimeout(timer);
  }
}
