import type { MaybePromise } from './contracts.js';
import type { ClosableScopedPersistence } from './scoped-lifecycle-contracts.js';

/** Resets the state in any case, then rejects when the persistence did not close. */
export async function closeAndResetState(
  persistence: ClosableScopedPersistence | undefined,
  resetUserScopedState: () => MaybePromise<void>,
): Promise<void> {
  let closeFailure: unknown;
  try {
    await persistence?.close();
  } catch (cause) {
    closeFailure = cause;
  } finally {
    await resetUserScopedState();
  }
  if (closeFailure !== undefined) {
    throw closeFailure instanceof Error
      ? closeFailure
      : new Error('Closing the active local-data partition failed.');
  }
}
