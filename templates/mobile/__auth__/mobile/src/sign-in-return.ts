import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
{% if context.pwa and not context.web %}import { Platform } from 'react-native';
{% endif %}{% if context.pwa and not context.web %}import { useNavigationContainerRef, usePathname, useSegments } from 'expo-router';
{% else %}import {
  useGlobalSearchParams,
  useNavigationContainerRef,
  usePathname,
  useSegments,
} from 'expo-router';
{% endif %}import { dropHeldParams, holdParams } from '@baukit/navigation';
import { useOpenLink } from '@baukit/navigation/expo-router';

{% if context.pwa and not context.web %}import { heldPage } from './held-page';
{% endif %}import { keepRoute } from './kept-route';
import {
  claimShownLink,
  consumeOpenedLink,
  dropLinkOfEndedSession,
  endOpenedLink,
  getOpenedLink,
  showOpenedLink,
  subscribeOpenedLink,
  type OpenedLink,
} from './opened-link';
import { parseAppRoute, parseHeldPage, type AppRoute } from './routes';
{% if context.pwa and not context.web %}import { openedPage, pathOf, takeSignInReturn, useReturnTo } from './web-sign-in-return';
{% endif %}
const START_ROUTE = '/';
const SIGN_IN_GROUP = '(auth)';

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

/** The route that the next sign-in opens. */
function waitingRoute(
  requested: AppRoute | null,
  linkBeforeReturnTo: OpenedLink | null,
): AppRoute | null {
  const link = getOpenedLink();
  const linkRoute = link?.route ?? null;
  const route = isNewerLink(link, linkBeforeReturnTo) ? linkRoute : (requested ?? linkRoute);
  return route === START_ROUTE ? null : route;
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
{% if context.pwa and not context.web %}    if (phase === 'signedOut' || pathOf(opened) === START_ROUTE || pathOf(opened) === current)
      return null;
{% else %}    if (phase === 'signedOut' || opened === START_ROUTE || opened === current) return null;
{% endif %}    return parseAppRoute(opened);
  }
  return link?.missed === true && current === START_ROUTE ? link.href : null;
}

/** Leaves the one-time code of a page out of its address. The screen reads it with `useHeldParams`. */
function withoutSecret(route: OpenedLink['href'] | null): OpenedLink['href'] | null {
  const page = parseHeldPage(route);
  if (page === null) return route;
  holdParams(page);
  return parseAppRoute(page.opensAt);
}

{% if context.pwa and not context.web %}/** A web page that starts with a session keeps its address, because the page load did not sign in. */
function routeToOpen(
  chosen: AppRoute | null,
  started: OpenedLink['href'] | null,
): OpenedLink['href'] | null {
  if (chosen === null && Platform.OS === 'web') return started;
  return withoutSecret(chosen ?? started);
}

{% endif %}/** The key of the route that the navigator of the root layout is on, or `null` until it is there. */
function openRouteKey(container: ReturnType<typeof useNavigationContainerRef>): string | null {
  const root = container.current?.getRootState();
  const navigator = root?.routes[root.index]?.state;
  if (navigator?.stale !== false) return null;
  return navigator.routes[navigator.index]?.key ?? null;
}

/**
 * Tells an effect whether the navigation has settled: the navigator of the root layout is there,
 * and `usePathname` shows the route it is on. Until the navigator has rendered, Expo Router still
 * opens the link that started the app by itself, `usePathname` does not show it on Android, and a
 * navigation would replace it. When a route guard changes, the navigator is on the next route
 * before `usePathname` says so. The `state` event ends that time. The effect has to ask, because
 * the navigator can go in the commit that runs the effect.
 */
function useSettledNavigation(): () => boolean {
  const container = useNavigationContainerRef();
  const [announced, setAnnounced] = useState<string | null>(null);
  useEffect(
    () =>
      container.addListener('state', () => {
        setAnnounced(openRouteKey(container));
      }),
    [container],
  );
  return useCallback(
    () => announced !== null && openRouteKey(container) === announced,
    [announced, container],
  );
}

/**
 * Drops a link once its screen is open. A link that waits for the sign-in also goes when the user
 * opens a screen that needs no session, such as an invitation. A sign-in there stays on that screen.
 */
function useNavigationDropsLink(
  signedIn: boolean,
  pathname: string,
  link: OpenedLink | null,
  navigationIsSettled: () => boolean,
): void {
  const onSignInScreen = useSegments()[0] === SIGN_IN_GROUP;
  const before = useRef({ pathname, link });
  useEffect(() => {
    const { current } = before;
    const isOlder = link === current.link && pathname !== current.pathname;
    before.current = { pathname, link };
    if (signedIn || onSignInScreen || pathname === START_ROUTE) return;
    if (link === null || !navigationIsSettled()) return;
    if (link.route === pathname) showOpenedLink();
    else if (isOlder || link.missed) endOpenedLink();
  }, [link, navigationIsSettled, onSignInScreen, pathname, signedIn]);
}

/**
 * Drops the opened link when the session of `account` ends, also when another account follows
 * directly. `undefined` says that nobody is signed in. Call it above every screen that can hide the
 * navigation, such as an onboarding, because `useSignInReturn` sees no session end behind one.
 */
export function useLinkForOneAccount(account: string | undefined): void {
  const lastAccount = useRef<string>(undefined);
  useEffect(() => {
    if (lastAccount.current !== undefined && lastAccount.current !== account) {
      endOpenedLink();
      dropHeldParams();
{% if context.pwa and not context.web %}      heldPage.drop();
{% endif %}    }
    if (account !== undefined) claimShownLink();
    lastAccount.current = account;
  }, [account]);
}

/**
 * Opens the `returnTo` route of the sign-in screen once the user has signed in, or the link that
 * opened the native app meanwhile. The newer of the two wins. When the app restores the session at
 * its start, it opens the route of that start, which the route guard left meanwhile.
 */
export function useSignInReturn(signedIn: boolean, authReady: boolean): void {
  const openLink = useOpenLink();
{% if not context.pwa or context.web %}  const { returnTo } = useGlobalSearchParams();
{% endif %}  const pathname = usePathname();
  const navigationIsSettled = useSettledNavigation();
  const link = useSyncExternalStore(subscribeOpenedLink, getOpenedLink, getOpenedLink);
  useNavigationDropsLink(signedIn, pathname, link, navigationIsSettled);
  const pending = useRef<AppRoute | null>(null);
  const linkBeforeReturnTo = useRef<OpenedLink | null>(null);
  {% if context.pwa and not context.web %}const readReturnTo = useReturnTo();
  const [page] = useState(() => openedPage(pathname));
  const opened = useRef(link === null ? page : START_ROUTE);
{% else %}const opened = useRef(link === null ? pathname : START_ROUTE);
{% endif %}
  const restoredOn = useRef<string | null>(null);
  const phase = useRef<Phase>('new');
  useEffect(() => {
    if (!signedIn) {
      const requested = parseAppRoute({% if context.pwa and not context.web %}readReturnTo(){% else %}returnTo{% endif %});
      if (requested !== pending.current) linkBeforeReturnTo.current = getOpenedLink();
      pending.current = requested;
      phase.current = phaseWithoutSession(phase.current, authReady);
      if (authReady) keepRoute(waitingRoute(requested, linkBeforeReturnTo.current));
      return;
    }
    if (!navigationIsSettled()) return;
    phase.current = phaseWithSession(phase.current, pathname, restoredOn.current);
    const started = startRoute(phase.current, link, opened.current, pathname);
    const requested = isNewerLink(link, linkBeforeReturnTo.current) ? null : pending.current;
{% if context.pwa and not context.web %}    const remembered = takeSignInReturn();
    const route = routeToOpen(requested ?? remembered, started);
{% else %}    const route = withoutSecret(requested ?? started);
{% endif %}    pending.current = null;
    if (route !== null || link?.missed === false) phase.current = 'over';
    if (phase.current === 'over') {
      consumeOpenedLink();
    } else if (phase.current !== 'restored') {
      phase.current = 'restored';
      restoredOn.current = pathname;
    }
    if (route !== null) openLink(route);
  }, [authReady, link, navigationIsSettled, openLink, pathname, {% if context.pwa and not context.web %}readReturnTo{% else %}returnTo{% endif %}, signedIn]);
}
