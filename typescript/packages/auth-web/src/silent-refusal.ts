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
