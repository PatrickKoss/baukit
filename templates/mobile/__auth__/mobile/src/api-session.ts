let confirmedProfileId: string | undefined;

/** Binds API requests to the confirmed profile. It is unset until the server confirms the token. */
export function setApiSessionSubject(profileId: string | undefined): void {
  confirmedProfileId = profileId;
}

export function apiSessionSubject(): string | undefined {
  return confirmedProfileId;
}
