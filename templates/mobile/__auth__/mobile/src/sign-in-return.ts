import { useEffect, useRef, useSyncExternalStore } from 'react';
{% if context.pwa and not context.web %}import { Platform } from 'react-native';
{% endif %}import { useGlobalSearchParams, usePathname, useRouter } from 'expo-router';

import {
  forgetOpenedLink,
  getOpenedLink,
  subscribeOpenedLink,
  type OpenedLink,
} from './opened-link';
{% if context.pwa and not context.web %}import { PRODUCT_NAME } from './product';
{% endif %}import { parseAppRoute, type AppRoute } from './routes';

const START_ROUTE = '/';
{% if context.pwa and not context.web %}const RETURN_ROUTE_KEY = `${PRODUCT_NAME}.return-route`;

/** Keeps `returnTo` across the page load that ends a sign-in in the browser. */
export function rememberSignInReturn(returnTo: unknown): void {
  if (Platform.OS !== 'web') return;
  const route = parseAppRoute(returnTo);
  try {
    if (route === null) window.sessionStorage.removeItem(RETURN_ROUTE_KEY);
    else window.sessionStorage.setItem(RETURN_ROUTE_KEY, route);
  } catch {
    return;
  }
}

function takeSignInReturn(): AppRoute | null {
  if (Platform.OS !== 'web') return null;
  try {
    const route = window.sessionStorage.getItem(RETURN_ROUTE_KEY);
    window.sessionStorage.removeItem(RETURN_ROUTE_KEY);
    return parseAppRoute(route);
  } catch {
    return null;
  }
}
{% endif %}
/**
 * `guarded`: the route guard may have left the opened route, because the session is not there yet.
 * `restored`: the session is there, and only a link that Expo Router missed may still open.
 */
type StartPhase = 'new' | 'guarded' | 'restored' | 'over';

function phaseWithoutSession(phase: StartPhase, authReady: boolean): StartPhase {
  if (authReady) return 'over';
  return phase === 'new' ? 'guarded' : phase;
}

function startRoute(
  phase: StartPhase,
  link: OpenedLink | null,
  opened: string,
  current: string,
): AppRoute | null {
  if (phase === 'over') return null;
  if (phase === 'guarded') {
    const route = link?.route ?? opened;
    return route === START_ROUTE || route === current ? null : parseAppRoute(route);
  }
  return link?.missed === true && current === START_ROUTE ? link.route : null;
}

/**
 * Opens the `returnTo` route of the sign-in screen once the user has signed in. When the app
 * restores the session at its start, it opens the route of that start, which the route guard left
 * meanwhile.
 */
export function useSignInReturn(signedIn: boolean, authReady: boolean): void {
  const router = useRouter();
  const { returnTo } = useGlobalSearchParams();
  const pathname = usePathname();
  const link = useSyncExternalStore(subscribeOpenedLink, getOpenedLink, getOpenedLink);
  const pending = useRef<AppRoute | null>(null);
  const opened = useRef(pathname);
  const restoredOn = useRef<string | null>(null);
  const phase = useRef<StartPhase>('new');
  useEffect(() => {
    if (!signedIn) {
      pending.current = parseAppRoute(returnTo);
      phase.current = phaseWithoutSession(phase.current, authReady);
      if (phase.current === 'over') forgetOpenedLink();
      return;
    }
    const userLeft = pathname !== START_ROUTE && pathname !== restoredOn.current;
    if (phase.current === 'restored' && userLeft) phase.current = 'over';
    const started = startRoute(phase.current, link, opened.current, pathname);
{% if context.pwa and not context.web %}    const remembered = takeSignInReturn();
    const route = pending.current ?? remembered ?? started;
{% else %}    const route = pending.current ?? started;
{% endif %}    pending.current = null;
    if (route !== null || link?.missed === false) phase.current = 'over';
    if (phase.current === 'over') {
      forgetOpenedLink();
    } else if (phase.current !== 'restored') {
      phase.current = 'restored';
      restoredOn.current = pathname;
    }
    if (route !== null) router.replace(route);
  }, [authReady, link, pathname, returnTo, router, signedIn]);
}
