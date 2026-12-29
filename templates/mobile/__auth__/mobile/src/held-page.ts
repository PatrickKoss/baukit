{% if context.pwa and not context.web %}import type { HeldPage } from '@baukit/navigation';

import { parseHeldPage } from './routes';

/** The page with a one-time code that this page load opened, while nobody has signed in. */
let waiting: HeldPage | null = null;
/** What the next sign-in asks for: a route, `null` for another page, `undefined` for no page. */
let requested: string | null | undefined;
let arrived: HeldPage | null = null;

function isPathOf({ route }: HeldPage, pathname: string): boolean {
  const [path = ''] = route.split('?', 1);
  return path === pathname || decodeURIComponent(path) === pathname;
}

/**
 * Carries a page with a one-time code through a sign-in of the web build. It is only in the memory of
 * the page. The backend keeps it while the browser is at the provider.
 */
export const heldPage = {
  waitForSignIn: (page: HeldPage | null): void => {
    waiting = page;
  },
  /** Forgets the waiting page when another one is open. */
  leaveFor: (pathname: string): void => {
    if (waiting !== null && !isPathOf(waiting, pathname)) waiting = null;
  },
  /** Chooses the page of the next sign-in. False says that `returnTo` holds no one-time code. */
  request: (returnTo: unknown): boolean => {
    const page = returnTo === undefined ? waiting : parseHeldPage(returnTo);
    requested = page?.route ?? (returnTo === undefined ? undefined : null);
    return page !== null;
  },
  takeRequested: (): string | null | undefined => {
    const route = requested;
    requested = undefined;
    return route;
  },
  /** Takes the route that came back with the sign-in, if `routes.ts` declares it. */
  arrive: (returnRoute: unknown): void => {
    arrived = parseHeldPage(returnRoute);
  },
  takeArrived: (): HeldPage | null => {
    const page = arrived;
    arrived = null;
    return page;
  },
  drop: (): void => {
    waiting = null;
    requested = undefined;
    arrived = null;
  },
};
{% endif %}