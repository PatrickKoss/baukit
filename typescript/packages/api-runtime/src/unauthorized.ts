import { isAccountChangedError } from './account.js';
import { NetworkError } from './errors.js';
import type {
  TokenProvider,
  UnauthorizedContext,
  UnauthorizedHandler,
  UnauthorizedRecovery,
} from './index.js';
import { isAbortError, throwIfAborted } from './retry.js';

/** Observer failures must not replace the normalized API failure. */
export async function notifyObserver(notify: () => void | Promise<void>): Promise<void> {
  try {
    await notify();
  } catch {
    // The caller rethrows the original normalized error.
  }
}

/** The request could not be prepared. That says nothing about the API, so the runtime does not retry it. */
export class UnsentError extends NetworkError {}

export function unsentError(
  cause: unknown,
  requestId: string,
  signal: AbortSignal | null,
): UnsentError {
  const aborted = signal?.aborted === true || isAbortError(cause);
  return new UnsentError(
    aborted ? 'API request was aborted' : 'API network request failed',
    requestId,
    cause,
    aborted,
  );
}

/** `onUnauthorized` or `tokenProvider` could not renew the credentials. */
export class RenewalError extends UnsentError {
  constructor(requestId: string, cause: unknown) {
    super('API credentials could not be renewed', requestId, cause);
  }
}

/** Resolves to a `RenewalError` when the hook fails while the session of the request goes on. */
export async function askForRecovery(
  onUnauthorized: UnauthorizedHandler,
  context: UnauthorizedContext,
  requestId: string,
  hasSessionEnded: () => Promise<boolean>,
): Promise<UnauthorizedRecovery | RenewalError | undefined> {
  try {
    const recovery: unknown = await onUnauthorized(context);
    return recovery === 'retry-once' || recovery === 'handled' ? recovery : undefined;
  } catch (cause) {
    if (isAccountChangedError(cause) || (await hasSessionEnded())) return undefined;
    return new RenewalError(requestId, cause);
  }
}

/** Rejects with a `RenewalError` when the provider fails, unless the request ended meanwhile. */
export async function requestToken(
  tokenProvider: TokenProvider,
  signal: AbortSignal,
  requestId: string,
): Promise<string | null> {
  try {
    return await tokenProvider();
  } catch (cause) {
    throwIfAborted(signal, requestId);
    if (isAccountChangedError(cause)) throw cause;
    throw new RenewalError(requestId, cause);
  }
}
