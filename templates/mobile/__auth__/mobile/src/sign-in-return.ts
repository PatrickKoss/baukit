import { useEffect, useRef } from 'react';
{% if context.pwa and not context.web %}import { Platform } from 'react-native';
{% endif %}import { useGlobalSearchParams, usePathname, useRouter } from 'expo-router';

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
function restoredRoute(opened: string | null, current: string): AppRoute | null {
  return opened === START_ROUTE || opened === current ? null : parseAppRoute(opened);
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
  const pending = useRef<AppRoute | null>(null);
  const opened = useRef<string | null>(pathname);
  useEffect(() => {
    if (!signedIn) {
      pending.current = parseAppRoute(returnTo);
      if (authReady) opened.current = null;
      return;
    }
    const restored = restoredRoute(opened.current, pathname);
{% if context.pwa and not context.web %}    const remembered = takeSignInReturn();
    const route = pending.current ?? remembered ?? restored;
{% else %}    const route = pending.current ?? restored;
{% endif %}    pending.current = null;
    opened.current = null;
    if (route !== null) router.replace(route);
  }, [authReady, pathname, returnTo, router, signedIn]);
}
