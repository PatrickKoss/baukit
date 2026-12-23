{% if context.pwa and not context.web %}import { useCallback, useEffect, useRef, useState } from 'react';
import { Platform } from 'react-native';
import {
  useGlobalSearchParams,
  useNavigationContainerRef,
  usePathname,
  useRouter,
  useSegments,
} from 'expo-router';
import { createSignInReturn } from '@baukit/navigation';

import type { ProductAuth } from './auth';
import { PRODUCT_NAME } from './product';
import { parseSignInReturn, type AppRoute } from './routes';

const START_ROUTE = '/';
const SIGN_IN_GROUP = '(auth)';

type SessionState = Pick<ProductAuth, 'ready' | 'sessionExpiredReason' | 'signInStopped'>;

interface Container {
  readonly current: {
    readonly getCurrentRoute: () => { readonly params?: object } | undefined;
  } | null;
}

const signInReturn = createSignInReturn({
  key: `${PRODUCT_NAME}.return-route`,
  storage: () => window.sessionStorage,
  parse: parseSignInReturn,
});

/**
 * Keeps the route of `returnTo` across the page load that ends a sign-in in the browser. Of its query
 * it keeps the parameters that `SIGN_IN_QUERY` in `routes.ts` names, and it drops the fragment. Keep
 * secrets out of these parameters and out of the path of a linkable route.
 */
export function rememberSignInReturn(returnTo: unknown): void {
  if (Platform.OS === 'web') signInReturn.remember(returnTo);
}

/** Returns the kept route once. */
export function takeSignInReturn(): AppRoute | null {
  return Platform.OS === 'web' ? signInReturn.take() : null;
}

/** The page of a page load, with its query. On native it is only the path. */
export function openedPage(pathname: string): string {
  return Platform.OS === 'web' ? `${pathname}${window.location.search}` : pathname;
}

/** The hooks of Expo Router decode a parameter a second time, which splits a value with an encoded `&`. */
function openParams(container: Container): Readonly<Record<string, unknown>> {
  return { ...container.current?.getCurrentRoute()?.params };
}

function openPage(pathname: string, container: Container): AppRoute | null {
  const query = Object.entries(openParams(container)).flatMap(([name, value]) =>
    [value]
      .flat()
      .filter((item) => typeof item === 'string')
      .map((item) => `${encodeURIComponent(name)}=${encodeURIComponent(item)}`),
  );
  return parseSignInReturn(`${pathname}?${query.join('&')}`);
}

/** Reads the `returnTo` of the open screen, in the web build with its encoded values unchanged. */
export function useReturnTo(): () => unknown {
  const container = useNavigationContainerRef();
  const { returnTo } = useGlobalSearchParams();
  return useCallback(
    () => (Platform.OS === 'web' ? openParams(container)['returnTo'] : returnTo),
    [container, returnTo],
  );
}

export function pathOf(route: string): string {
  return route.split('?', 1)[0] ?? route;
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
  const container = useNavigationContainerRef();
  const params = useGlobalSearchParams();
  const { returnTo } = params;
  const pathname = usePathname();
  const onSignInScreen = useSegments()[0] === SIGN_IN_GROUP;
  const expired = sessionExpiredReason === 'refresh_rejected';
  const [opened] = useState(() => parseSignInReturn(openedPage(pathname)));
  const route = useRef(opened);
  const session = useRef<{ readonly expiredBefore: boolean } | null>(null);
  useEffect(() => {
    if (signedIn) {
      route.current = openPage(pathname, container);
      session.current = { expiredBefore: expired };
      return;
    }
    if (session.current !== null && !hasExpired(session.current, expired)) route.current = null;
    session.current = null;
  }, [container, expired, params, pathname, signedIn]);
  useEffect(() => {
    if (Platform.OS !== 'web' || signedIn || !ready) return;
    if (signInStopped === true) route.current = takeSignInReturn() ?? route.current;
    if (!onSignInScreen) {
      const isOpen = route.current !== null && pathOf(route.current) === pathname;
      if (pathname !== START_ROUTE && !isOpen) route.current = null;
      return;
    }
    const waiting = route.current;
    route.current = null;
    if (returnTo !== undefined || waiting === null || waiting === START_ROUTE) return;
    router.setParams({ returnTo: waiting });
  }, [onSignInScreen, pathname, ready, returnTo, router, signInStopped, signedIn]);
}
{% endif %}