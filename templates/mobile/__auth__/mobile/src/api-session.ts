import { useSyncExternalStore } from 'react';

import { authClient } from './auth';

interface ConfirmedSession {
  readonly accessToken: string;
  readonly profileId: string;
}

let confirmed: ConfirmedSession | undefined;
const listeners = new Set<() => void>();

/** Binds API requests to the profile the server confirmed for this access token. */
export function confirmApiSession(session: ConfirmedSession): void {
  confirmed = session;
  for (const listener of listeners) listener();
}

/**
 * The confirmed profile of the current session. It reads the session on every call, so it is unset
 * from the tick in which the token changes until the server confirms the new one. A profile that only
 * the device remembers is not confirmed.
 */
export function apiSessionSubject(): string | undefined {
  if (confirmed === undefined) return undefined;
  return authClient.session()?.accessToken === confirmed.accessToken
    ? confirmed.profileId
    : undefined;
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** `apiSessionSubject` for a component. Wait for it before work that needs the server's word. */
export function useApiSessionSubject(): string | undefined {
  return useSyncExternalStore(subscribe, apiSessionSubject);
}
