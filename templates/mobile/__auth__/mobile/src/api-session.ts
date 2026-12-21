import { authClient } from './auth';

interface ConfirmedSession {
  readonly accessToken: string;
  readonly profileId: string;
}

let confirmed: ConfirmedSession | undefined;

/** Binds API requests to the profile the server confirmed for this access token. */
export function confirmApiSession(session: ConfirmedSession): void {
  confirmed = session;
}

/**
 * The confirmed profile of the current session. It reads the session on every call, so it is unset
 * from the tick in which the token changes until the server confirms the new one.
 */
export function apiSessionSubject(): string | undefined {
  if (confirmed === undefined) return undefined;
  return authClient.session()?.accessToken === confirmed.accessToken
    ? confirmed.profileId
    : undefined;
}
