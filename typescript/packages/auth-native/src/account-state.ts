import type { OidcSession, SessionExpiredEvent } from './native-oidc-types.js';

/** The session, or how the last one ended while nobody is signed in. Never both. */
export type AccountState =
  | { readonly session: OidcSession; readonly ended?: never }
  | { readonly session?: never; readonly ended?: SessionExpiredEvent };

/** The part of a sign-in client that `subscribeAccountState` reads. */
export interface AccountStateClient {
  session(): OidcSession | undefined;
  subscribe(listener: (session: OidcSession | undefined) => void): () => void;
  subscribeSessionExpired(listener: (event: SessionExpiredEvent) => void): () => void;
}

/**
 * Calls the listener at once and after every change with the whole state. An end stays until the next
 * session, also when the client says again that there is none. It is dropped while the client has a
 * session.
 */
export function subscribeAccountState(
  client: AccountStateClient,
  listener: (state: AccountState) => void,
): () => void {
  let hasEnded = false;
  const follow = (published: OidcSession | undefined): void => {
    const session = published ?? client.session();
    if (session !== undefined) {
      hasEnded = false;
      listener({ session });
    } else if (!hasEnded) {
      listener({});
    }
  };
  follow(undefined);
  const unsubscribe = client.subscribe(follow);
  const unsubscribeExpired = client.subscribeSessionExpired((ended) => {
    if (client.session() !== undefined) return;
    hasEnded = true;
    listener({ ended });
  });
  return () => {
    unsubscribe();
    unsubscribeExpired();
  };
}
