import type { SignOutOutcome } from './auth';

/**
 * Rejects and keeps the preferences of the account when it is still signed in. The preferences of an
 * account that signed in meanwhile stay too.
 */
export async function signOutWithPreferenceReset(options: {
  readonly resetPreferenceIdentity: () => Promise<void>;
  readonly signOut: () => Promise<SignOutOutcome | undefined>;
}): Promise<SignOutOutcome> {
  const result = await options.signOut();
  if (result === undefined) throw new Error('The account is still signed in.');
  if (result.anotherSignedIn !== true) await options.resetPreferenceIdentity();
  return result;
}
