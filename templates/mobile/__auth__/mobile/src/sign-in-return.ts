import { useEffect, useRef } from 'react';
{% if context.pwa and not context.web %}import { Platform } from 'react-native';
{% endif %}import { useGlobalSearchParams, useRouter } from 'expo-router';

{% if context.pwa and not context.web %}import { PRODUCT_NAME } from './product';
{% endif %}import { parseAppRoute, type AppRoute } from './routes';
{% if context.pwa and not context.web %}
const RETURN_ROUTE_KEY = `${PRODUCT_NAME}.return-route`;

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
/** Opens the `returnTo` route of the sign-in screen once the user has signed in. */
export function useSignInReturn(signedIn: boolean): void {
  const router = useRouter();
  const { returnTo } = useGlobalSearchParams();
  const pending = useRef<AppRoute | null>(null);
  useEffect(() => {
    if (!signedIn) {
      pending.current = parseAppRoute(returnTo);
      return;
    }
{% if context.pwa and not context.web %}    const remembered = takeSignInReturn();
    const route = pending.current ?? remembered;
{% else %}    const route = pending.current;
{% endif %}    pending.current = null;
    if (route !== null) router.replace(route);
  }, [returnTo, router, signedIn]);
}
