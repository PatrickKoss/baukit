import type { OidcError } from '@baukit/api-runtime/oidc-error';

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

/** How long a start waits for the provider before it goes on with what the device knows. */
export const START_WAIT_MS = 5_000;

/** Waits for `answer`, and at most for the start limit. A late failure of `answer` is dropped. */
export async function withinStartWait(answer: Promise<unknown>): Promise<void> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const limit = new Promise<void>((resolve) => {
    timer = setTimeout(resolve, START_WAIT_MS);
  });
  try {
    await Promise.race([answer, limit]);
  } finally {
    clearTimeout(timer);
  }
}
