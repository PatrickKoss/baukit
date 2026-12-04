import { PRODUCT_NAME } from './product';
import { parseAppRoute, type AppRoute } from './routes';

export const DELETE_PROFILE_PAGE = 'delete-profile';

/** The public account deletion link for app store listings; it works without the mobile app. */
export const DELETE_PROFILE_HREF = `/?page=${DELETE_PROFILE_PAGE}`;

const RETURN_ROUTE_KEY = `${PRODUCT_NAME}.return-route`;

type PageStorage = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

/** Remembers a route across the sign-in redirect, which always returns to `/`. */
export function rememberSignInReturn(storage: () => PageStorage, route: AppRoute): void {
  try {
    storage().setItem(RETURN_ROUTE_KEY, route);
  } catch {
    // Blocked storage only costs the return trip: the user lands on the home page signed in.
    return;
  }
}

/** The route sign-in started on, if it is one of the app's. Clears it either way. */
export function takeSignInReturn(storage: () => PageStorage): AppRoute | null {
  try {
    const target = storage();
    const route = target.getItem(RETURN_ROUTE_KEY);
    target.removeItem(RETURN_ROUTE_KEY);
    return parseAppRoute(route);
  } catch {
    return null;
  }
}
