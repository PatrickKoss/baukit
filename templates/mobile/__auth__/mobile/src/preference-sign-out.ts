import type { SignOutResult } from '@baukit/auth-native';

/** Rejects and keeps the preferences of the account when it is still signed in. */
export async function signOutWithPreferenceReset(options: {
  readonly resetPreferenceIdentity: () => Promise<void>;
  readonly signOut: () => Promise<SignOutResult | undefined>;
}): Promise<SignOutResult> {
  const result = await options.signOut();
  if (result === undefined) throw new Error('The account is still signed in.');
  await options.resetPreferenceIdentity();
  return result;
}
