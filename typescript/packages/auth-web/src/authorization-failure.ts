/**
 * Why the provider refused an authorization request.
 *
 * - `already_signed_in`: the browser already has a session at the provider, for example because a
 *   signed-in person opened the registration form, or another tab finished the sign-in. The next
 *   plain sign-in uses that session.
 * - `access_denied`: the person declined.
 * - `other`: every other answer. The text of the provider is not part of the error.
 */
export type AuthorizationFailureReason = 'already_signed_in' | 'access_denied' | 'other';

export function authorizationFailureReason(
  error: string | null | undefined,
  description: string | null | undefined,
): AuthorizationFailureReason {
  if (error === 'access_denied') return 'access_denied';
  return error === 'temporarily_unavailable' && description === 'authentication_expired'
    ? 'already_signed_in'
    : 'other';
}

const SILENT_REFUSALS = [
  'login_required',
  'interaction_required',
  'consent_required',
  'account_selection_required',
];

/** Whether the provider needs a page for this sign-in, which `prompt=none` did not allow. */
export function isSilentRefusal(error: string): boolean {
  return SILENT_REFUSALS.includes(error);
}
