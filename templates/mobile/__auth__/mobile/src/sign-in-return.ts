import { useEffect, useRef } from 'react';
import { useGlobalSearchParams, useRouter } from 'expo-router';

import { parseAppRoute, type AppRoute } from './routes';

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
    const route = pending.current;
    pending.current = null;
    if (route !== null) router.replace(route);
  }, [returnTo, router, signedIn]);
}
