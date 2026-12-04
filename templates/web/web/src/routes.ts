import { createRouteGuard, type RouteOf } from '@baukit/navigation';

/** Every static page. Links outside this list do not compile, and `qa-smoke` opens each one. */
export const STATIC_ROUTES = ['/'] as const;

/** A link inside this app. Every page is `/` with a query or a hash. */
export type AppRoute = RouteOf<(typeof STATIC_ROUTES)[number]>;

/** The only way to turn a notification's route or a sign-in return path into a link. */
export const parseAppRoute: (value: unknown) => AppRoute | null = createRouteGuard(STATIC_ROUTES);
