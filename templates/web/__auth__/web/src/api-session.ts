let session = 0;
let confirmedProfileId: string | undefined;

/**
 * Unbinds API requests from the profile. Call it in the tick in which the session changes or ends,
 * because the next request already gets the new token.
 */
export function endApiSession(): void {
  session += 1;
  confirmedProfileId = undefined;
}

/**
 * Starts to confirm the profile of the current session. The returned function binds API requests to
 * it, or returns `false` when the session changed in the meantime.
 */
export function confirmApiSession(): (profileId: string) => boolean {
  const confirmedIn = session;
  return (profileId) => {
    if (confirmedIn !== session) return false;
    confirmedProfileId = profileId;
    return true;
  };
}

/** The confirmed profile. It is unset until the server confirms the session. */
export function apiSessionSubject(): string | undefined {
  return confirmedProfileId;
}
