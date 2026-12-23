import type { UnauthorizedContext, UnauthorizedHandler, UnauthorizedRecovery } from './index.js';

/** Observer failures must not replace the normalized API failure. */
export async function notifyObserver(notify: () => void | Promise<void>): Promise<void> {
  try {
    await notify();
  } catch {
    // The caller rethrows the original normalized error.
  }
}

export async function askForRecovery(
  onUnauthorized: UnauthorizedHandler,
  context: UnauthorizedContext,
): Promise<UnauthorizedRecovery | undefined> {
  try {
    const recovery: unknown = await onUnauthorized(context);
    return recovery === 'retry-once' || recovery === 'handled' ? recovery : undefined;
  } catch {
    return undefined;
  }
}
