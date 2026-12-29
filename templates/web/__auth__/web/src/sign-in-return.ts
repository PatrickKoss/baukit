import { useEffect, useRef } from 'react';
import { createSignInReturn, holdParams, type HeldPage } from '@baukit/navigation';

import { authClient } from './auth';
import type { AuthSession, SignInRequest } from './auth-session';
import { PRODUCT_NAME } from './product';
import { parseHeldPage, parseSignInReturn } from './routes';

const START_PAGE = '/';

const signInReturn = createSignInReturn({
  key: `${PRODUCT_NAME}.return-route`,
  storage: () => window.sessionStorage,
  parse: parseSignInReturn,
});

const currentPage = (): string =>
  `${window.location.pathname}${window.location.search}${window.location.hash}`;

interface LeftPage {
  readonly page: string;
  readonly hasExpired: boolean;
}

/** The page on which the session ended. */
function useLeftPage(session: AuthSession): () => LeftPage | undefined {
  const { authenticated, sessionExpiredReason } = session;
  const wasAuthenticated = useRef(false);
  const left = useRef<LeftPage>(undefined);
  useEffect(() => {
    if (wasAuthenticated.current && !authenticated) {
      left.current = {
        page: currentPage(),
        hasExpired: sessionExpiredReason === 'refresh_rejected',
      };
    }
    wasAuthenticated.current = authenticated;
  }, [authenticated, sessionExpiredReason]);
  return () => left.current;
}

/**
 * The page to return to, or `null`. Nobody returns to a page on which a session ended on purpose. A page
 * with a one-time code also goes when the session expired there, because another person can sign in next.
 */
function returnTarget(page: string, left: LeftPage | undefined): string | null {
  if (page !== left?.page) return page;
  return left.hasExpired && parseHeldPage(page) === null ? page : null;
}

/** On the start page the client can still bring back the page of a sign-in that stopped. */
function returnRoute(
  target: string | null,
  held: HeldPage | null,
): Pick<SignInRequest, 'returnRoute'> {
  if (held !== null) return { returnRoute: held.route };
  return parseSignInReturn(target) === START_PAGE ? {} : { returnRoute: null };
}

/** The address to open after a sign-in. The one-time code of a page goes to memory, not into it. */
function takeAddress(): string | null {
  const held = parseHeldPage(authClient.takeReturnRoute?.());
  const route = signInReturn.take();
  if (parseSignInReturn(currentPage()) !== START_PAGE) return null;
  if (held === null) return route;
  holdParams(held);
  return held.opensAt;
}

/**
 * Opens the page of a sign-in again, because the provider always sends the browser to the start page.
 * That is the page on which the sign-in began, or its `returnTo`.
 */
export function useSignInReturn(session: AuthSession, refreshSearch: () => void): AuthSession {
  const { authenticated, finishingSignIn } = session;
  const leftPage = useLeftPage(session);
  const cameFromProvider = useRef(finishingSignIn);
  useEffect(() => {
    if (finishingSignIn || !(authenticated || cameFromProvider.current)) return;
    cameFromProvider.current = false;
    const address = takeAddress();
    if (address === null) return;
    window.history.replaceState(null, '', address);
    refreshSearch();
  }, [authenticated, finishingSignIn, refreshSearch]);
  return {
    ...session,
    signIn: (options = {}) => {
      const target = options.returnTo ?? returnTarget(currentPage(), leftPage());
      const held = parseHeldPage(target);
      signInReturn.remember(held === null ? target : null);
      return session.signIn({ ...options, ...returnRoute(target, held) });
    },
  };
}
