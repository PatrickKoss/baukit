import { isAccountChangedError } from './account.js';
import { NetworkError } from './errors.js';
import type { UnauthorizedContext, UnauthorizedHandler, UnauthorizedRecovery } from './index.js';

/** Observer failures must not replace the normalized API failure. */
export async function notifyObserver(notify: () => void | Promise<void>): Promise<void> {
  try {
    await notify();
  } catch {
    // The caller rethrows the original normalized error.
  }
}

/** `onUnauthorized` or `tokenProvider` could not renew the credentials. The runtime does not send the request again. */
export class RenewalError extends NetworkError {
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
