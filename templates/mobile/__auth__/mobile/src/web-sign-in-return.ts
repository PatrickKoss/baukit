{% if context.pwa and not context.web %}import { useEffect, useRef } from 'react';
import { Platform } from 'react-native';
import { useGlobalSearchParams, usePathname, useRouter, useSegments } from 'expo-router';

import type { ProductAuth } from './auth';
import { PRODUCT_NAME } from './product';
import { parseAppRoute, type AppRoute } from './routes';

const START_ROUTE = '/';
const SIGN_IN_GROUP = '(auth)';
const RETURN_ROUTE_KEY = `${PRODUCT_NAME}.return-route`;

type SessionState = Pick<ProductAuth, 'ready' | 'sessionExpiredReason' | 'signInStopped'>;

/**
 * Keeps the route of `returnTo` across the page load that ends a sign-in in the browser. The query
 * is dropped, because it can hold a one-time code. Keep secrets out of the path of a linkable route.
 */
export function rememberSignInReturn(returnTo: unknown): void {
  if (Platform.OS !== 'web') return;
  const path = typeof returnTo === 'string' ? returnTo.split(/[?#]/u, 1)[0] : undefined;
  const route = parseAppRoute(path);
  try {
    if (route === null) window.sessionStorage.removeItem(RETURN_ROUTE_KEY);
    else window.sessionStorage.setItem(RETURN_ROUTE_KEY, route);
  } catch {
    return;
  }
}

/** Returns the kept route once. */
export function takeSignInReturn(): AppRoute | null {
  if (Platform.OS !== 'web') return null;
  try {
    const route = window.sessionStorage.getItem(RETURN_ROUTE_KEY);
    window.sessionStorage.removeItem(RETURN_ROUTE_KEY);
    return parseAppRoute(route);
  } catch {
    return null;
  }
}

/** An expiry that was reported before the session began says nothing about how it ended. */
function hasExpired(session: { readonly expiredBefore: boolean }, expired: boolean): boolean {
  return expired && !session.expiredBefore;
}

/**
 * Gives the sign-in screen of the web build a `returnTo` with the page that a link opened, or on which
 * the session expired. A sign-out drops the page, so that the next account does not open it, and so
 * does a newer `returnTo` or a screen that needs no session.
 */
export function useWebSignInReturn(
  signedIn: boolean,
  { ready, sessionExpiredReason, signInStopped }: SessionState,
): void {
  const router = useRouter();
  const { returnTo } = useGlobalSearchParams();
  const pathname = usePathname();
  const onSignInScreen = useSegments()[0] === SIGN_IN_GROUP;
  const expired = sessionExpiredReason === 'refresh_rejected';
  const route = useRef(parseAppRoute(pathname));
  const session = useRef<{ readonly expiredBefore: boolean } | null>(null);
  useEffect(() => {
    if (signedIn) {
      route.current = parseAppRoute(pathname);
      session.current = { expiredBefore: expired };
      return;
    }
    if (session.current !== null && !hasExpired(session.current, expired)) route.current = null;
    session.current = null;
  }, [expired, pathname, signedIn]);
  useEffect(() => {
    if (Platform.OS !== 'web' || signedIn || !ready) return;
    if (signInStopped === true) route.current = takeSignInReturn() ?? route.current;
    if (!onSignInScreen) {
      if (pathname !== START_ROUTE && pathname !== route.current) route.current = null;
      return;
    }
    const waiting = route.current;
    route.current = null;
    if (returnTo !== undefined || waiting === null || waiting === START_ROUTE) return;
    router.setParams({ returnTo: waiting });
  }, [onSignInScreen, pathname, ready, returnTo, router, signInStopped, signedIn]);
}
{% endif %}