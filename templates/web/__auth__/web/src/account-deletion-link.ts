import { PRODUCT_NAME } from './product';

export const DELETE_PROFILE_PAGE = 'delete-profile';

/** The public account deletion link for app store listings; it works without the mobile app. */
export const DELETE_PROFILE_HREF = `/?page=${DELETE_PROFILE_PAGE}`;

const RETURN_PAGE_KEY = `${PRODUCT_NAME}.return-page`;

type PageStorage = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

/** Remembers the deletion page across the sign-in redirect, which always returns to `/`. */
export function rememberDeletionReturn(storage: () => PageStorage): void {
  try {
    storage().setItem(RETURN_PAGE_KEY, DELETE_PROFILE_PAGE);
  } catch {
    // Blocked storage only costs the return trip: the user lands on the home page signed in.
    return;
  }
}

/** Whether sign-in started on the deletion page; clears the marker either way. */
export function takeDeletionReturn(storage: () => PageStorage): boolean {
  try {
    const target = storage();
    const page = target.getItem(RETURN_PAGE_KEY);
    target.removeItem(RETURN_PAGE_KEY);
    return page === DELETE_PROFILE_PAGE;
  } catch {
    return false;
  }
}
