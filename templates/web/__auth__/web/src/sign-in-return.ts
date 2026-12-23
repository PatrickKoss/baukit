import { useEffect, useRef } from 'react';
import { createSignInReturn } from '@baukit/navigation';

import type { AuthSession } from './auth-session';
import { PRODUCT_NAME } from './product';
import { parseSignInReturn, type AppRoute } from './routes';

const START_PAGE = '/';

const signInReturn = createSignInReturn({
  key: `${PRODUCT_NAME}.return-route`,
  storage: () => window.sessionStorage,
  parse: parseSignInReturn,
});

const currentPage = (): string =>
  `${window.location.pathname}${window.location.search}${window.location.hash}`;

/** The page of a session that ended on purpose. The next account does not return to it. */
function useLeftPage(session: AuthSession): () => string | undefined {
  const { authenticated, sessionExpiredReason } = session;
  const wasAuthenticated = useRef(false);
  const left = useRef<string>(undefined);
  useEffect(() => {
    if (wasAuthenticated.current && !authenticated) {
      left.current = sessionExpiredReason === 'refresh_rejected' ? undefined : currentPage();
    }
    wasAuthenticated.current = authenticated;
  }, [authenticated, sessionExpiredReason]);
  return () => left.current;
}

interface ReturningSession extends Omit<AuthSession, 'signIn'> {
  /** Returns to the current page after the sign-in, or to the given one. */
  readonly signIn: (returnTo?: AppRoute) => Promise<void>;
}

/** Opens the page of a sign-in again, because the provider always sends the browser to the start page. */
export function useSignInReturn(
  session: AuthSession,
  refreshSearch: () => void,
): ReturningSession {
  const { authenticated, finishingSignIn } = session;
  const leftPage = useLeftPage(session);
  const cameFromProvider = useRef(finishingSignIn);
  useEffect(() => {
    if (finishingSignIn || !(authenticated || cameFromProvider.current)) return;
    cameFromProvider.current = false;
    const route = signInReturn.take();
    if (route === null || parseSignInReturn(currentPage()) !== START_PAGE) return;
    window.history.replaceState(null, '', route);
    refreshSearch();
  }, [authenticated, finishingSignIn, refreshSearch]);
  return {
    ...session,
    signIn: (returnTo) => {
      const page = currentPage();
      signInReturn.remember(returnTo ?? (page === leftPage() ? null : page));
      return session.signIn();
    },
  };
}
