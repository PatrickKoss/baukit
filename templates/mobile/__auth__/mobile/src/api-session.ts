let confirmedProfileId: string | undefined;

/** Remembers the confirmed profile that local data must match before it syncs. */
export function setApiSessionSubject(profileId: string | undefined): void {
  confirmedProfileId = profileId;
}

export function apiSessionSubject(): string | undefined {
  return confirmedProfileId;
}
