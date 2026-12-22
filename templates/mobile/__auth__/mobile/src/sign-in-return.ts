import { useCallback, useEffect, useRef, useSyncExternalStore } from 'react';
{% if context.pwa and not context.web %}import { Platform } from 'react-native';
{% endif %}import {
  useGlobalSearchParams,
  useNavigationContainerRef,
  usePathname,
  useRouter,
  useSegments,
} from 'expo-router';

import {
  consumeOpenedLink,
  dropLinkOfEndedSession,
  endOpenedLink,
  getOpenedLink,
  subscribeOpenedLink,
  type OpenedLink,
} from './opened-link';
{% if context.pwa and not context.web %}import { PRODUCT_NAME } from './product';
{% endif %}import { parseAppRoute, type AppRoute } from './routes';

const START_ROUTE = '/';
const SIGN_IN_GROUP = '(auth)';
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
 * `signedOut`: there is no session, and an opened link waits for the next sign-in.
 * `restored`: the session is there, and only a link that Expo Router missed may still open.
 * `over`: the session is there, and Expo Router opens every link.
 */
type Phase = 'new' | 'guarded' | 'signedOut' | 'restored' | 'over';

function phaseWithoutSession(phase: Phase, authReady: boolean): Phase {
  if (phase === 'restored' || phase === 'over') {
    endOpenedLink();
    return 'signedOut';
  }
  if (phase === 'signedOut') return phase;
  if (!authReady) return 'guarded';
  dropLinkOfEndedSession();
  return 'signedOut';
}

function phaseWithSession(phase: Phase, current: string, restoredOn: string | null): Phase {
  const userLeft = current !== START_ROUTE && current !== restoredOn;
  return phase === 'restored' && userLeft ? 'over' : phase;
}

/** Android reports a missed link late, so it is older than a `returnTo`. */
function isNewerLink(link: OpenedLink | null, linkBeforeReturnTo: OpenedLink | null): boolean {
  return link !== null && !link.missed && link !== linkBeforeReturnTo;
}

function startRoute(
  phase: Phase,
  link: OpenedLink | null,
  opened: string,
  current: string,
): OpenedLink['href'] | null {
  if (phase === 'over') return null;
  if (phase === 'guarded' || phase === 'signedOut') {
    if (link !== null) return link.route === current ? null : link.href;
    if (phase === 'signedOut' || opened === START_ROUTE || opened === current) return null;
    return parseAppRoute(opened);
  }
  return link?.missed === true && current === START_ROUTE ? link.href : null;
}

function hasNavigator(container: ReturnType<typeof useNavigationContainerRef>): boolean {
  const root = container.current?.getRootState();
  return root?.routes[root.index]?.state?.stale === false;
}

/**
 * Tells an effect whether the navigator of the root layout is there. Until it has rendered, Expo
 * Router still opens the link that started the app by itself, `usePathname` does not show it on
 * Android, and a navigation would replace it. The effect has to ask, because the navigator can go
 * in the commit that runs the effect.
 */
function useNavigatorCheck(): () => boolean {
  const container = useNavigationContainerRef();
  const subscribe = useCallback(
    (listener: () => void) => container.addListener('state', listener),
    [container],
  );
  const isMounted = useCallback(() => hasNavigator(container), [container]);
  const hasRendered = useSyncExternalStore(subscribe, isMounted, () => false);
  return useCallback(() => hasRendered && isMounted(), [hasRendered, isMounted]);
}

/**
 * Drops a link once its screen is open. A link that waits for the sign-in also goes when the user
 * opens a screen that needs no session, such as an invitation. A sign-in there stays on that screen.
 */
function useNavigationDropsLink(
  signedIn: boolean,
  pathname: string,
  link: OpenedLink | null,
  navigatorIsMounted: () => boolean,
): void {
  const onSignInScreen = useSegments()[0] === SIGN_IN_GROUP;
  const before = useRef({ pathname, link });
  useEffect(() => {
    const { current } = before;
    const isOlder = link === current.link && pathname !== current.pathname;
    before.current = { pathname, link };
    if (signedIn || onSignInScreen || pathname === START_ROUTE) return;
    if (link === null || !navigatorIsMounted()) return;
    if (link.route === pathname) consumeOpenedLink();
    else if (isOlder || link.missed) endOpenedLink();
  }, [link, navigatorIsMounted, onSignInScreen, pathname, signedIn]);
}

/**
 * Drops the opened link when the session ends. Call it above every screen that can hide the
 * navigation, such as an onboarding, because `useSignInReturn` sees no session end behind one.
 */
export function useLinkForOneAccount(signedIn: boolean): void {
  const hadSession = useRef(false);
  useEffect(() => {
    if (hadSession.current && !signedIn) endOpenedLink();
    hadSession.current = signedIn;
  }, [signedIn]);
}

/**
 * Opens the `returnTo` route of the sign-in screen once the user has signed in, or the link that
 * opened the native app meanwhile. The newer of the two wins. When the app restores the session at
 * its start, it opens the route of that start, which the route guard left meanwhile.
 */
export function useSignInReturn(signedIn: boolean, authReady: boolean): void {
  const router = useRouter();
  const { returnTo } = useGlobalSearchParams();
  const pathname = usePathname();
  const navigatorIsMounted = useNavigatorCheck();
  const link = useSyncExternalStore(subscribeOpenedLink, getOpenedLink, getOpenedLink);
  useNavigationDropsLink(signedIn, pathname, link, navigatorIsMounted);
  const pending = useRef<AppRoute | null>(null);
  const linkBeforeReturnTo = useRef<OpenedLink | null>(null);
  const opened = useRef(link === null ? pathname : START_ROUTE);
  const restoredOn = useRef<string | null>(null);
  const phase = useRef<Phase>('new');
  useEffect(() => {
    if (!signedIn) {
      const requested = parseAppRoute(returnTo);
      if (requested !== pending.current) linkBeforeReturnTo.current = getOpenedLink();
      pending.current = requested;
      phase.current = phaseWithoutSession(phase.current, authReady);
      return;
    }
    if (!navigatorIsMounted()) return;
    phase.current = phaseWithSession(phase.current, pathname, restoredOn.current);
    const started = startRoute(phase.current, link, opened.current, pathname);
    const requested = isNewerLink(link, linkBeforeReturnTo.current) ? null : pending.current;
{% if context.pwa and not context.web %}    const remembered = takeSignInReturn();
    const route = requested ?? remembered ?? started;
{% else %}    const route = requested ?? started;
{% endif %}    pending.current = null;
    if (route !== null || link?.missed === false) phase.current = 'over';
    if (phase.current === 'over') {
      consumeOpenedLink();
    } else if (phase.current !== 'restored') {
      phase.current = 'restored';
      restoredOn.current = pathname;
    }
    if (route !== null) router.replace(route);
  }, [authReady, link, navigatorIsMounted, pathname, returnTo, router, signedIn]);
}
