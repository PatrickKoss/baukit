let confirmedProfileId: string | undefined;

/** Binds API requests to the confirmed profile, so none goes out with the token of a newer one. */
export function setApiSessionSubject(profileId: string | undefined): void {
  confirmedProfileId = profileId;
}

export function apiSessionSubject(): string | undefined {
  return confirmedProfileId;
}
