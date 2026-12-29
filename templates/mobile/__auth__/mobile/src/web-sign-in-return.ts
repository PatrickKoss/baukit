{% if context.pwa and not context.web %}import { useCallback, useEffect, useRef, useState } from 'react';
import { Platform } from 'react-native';
import {
  useGlobalSearchParams,
  useNavigationContainerRef,
  usePathname,
  useRouter,
  useSegments,
} from 'expo-router';
import { createSignInReturn, holdParams } from '@baukit/navigation';

import type { ProductAuth } from './auth';
import { heldPage } from './held-page';
import { PRODUCT_NAME } from './product';
import { parseAppRoute, parseHeldPage, parseSignInReturn, type AppRoute } from './routes';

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
 * it keeps the parameters that `SIGN_IN_QUERY` in `routes.ts` names, and it drops the fragment. It
 * keeps no route that `ROUTE_STORAGE` there leaves in memory. The backend keeps a page with a one-time
 * code, and the browser stores nothing of it.
 */
export function rememberSignInReturn(returnTo: unknown): void {
  if (Platform.OS !== 'web') return;
  signInReturn.remember(heldPage.request(returnTo) ? null : returnTo);
}

/** Returns the kept route once. A page with a one-time code opens at its address without the code. */
export function takeSignInReturn(): AppRoute | null {
  if (Platform.OS !== 'web') return null;
  const page = heldPage.takeArrived();
  if (page === null) return signInReturn.take();
  holdParams(page);
  return parseAppRoute(page.opensAt);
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

/**
 * Gives the sign-in screen of the web build a `returnTo` with the page that a link opened, or on which
 * the session expired. A sign-out drops the page, so that the next account does not open it, and so
 * does a newer `returnTo` or a screen that needs no session. A page with a one-time code gets no
 * `returnTo`, because the address would show the code. It waits in `held-page.ts`.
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
  const [held] = useState(() =>
    Platform.OS === 'web' ? parseHeldPage(openedPage(pathname)) : null,
  );
  const [opened] = useState(() => (held === null ? parseSignInReturn(openedPage(pathname)) : null));
  const route = useRef(opened);
  const wasSignedIn = useRef(false);
  useEffect(() => {
    heldPage.waitForSignIn(held);
  }, [held]);
  useEffect(() => {
    if (signedIn) {
      heldPage.waitForSignIn(null);
      route.current = openPage(pathname, container);
      wasSignedIn.current = true;
      return;
    }
    if (wasSignedIn.current && !expired) route.current = null;
    wasSignedIn.current = false;
  }, [container, expired, params, pathname, signedIn]);
  useEffect(() => {
    if (Platform.OS !== 'web' || signedIn || !ready) return;
    if (signInStopped === true) route.current = takeSignInReturn() ?? route.current;
    if (!onSignInScreen) {
      const isOpen = route.current !== null && pathOf(route.current) === pathname;
      if (pathname !== START_ROUTE && !isOpen) route.current = null;
      if (pathname !== START_ROUTE) heldPage.leaveFor(pathname);
      return;
    }
    const waiting = route.current;
    route.current = null;
    if (returnTo !== undefined || waiting === null || waiting === START_ROUTE) return;
    router.setParams({ returnTo: waiting });
  }, [onSignInScreen, pathname, ready, returnTo, router, signInStopped, signedIn]);
}
{% endif %}