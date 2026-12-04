{% if context.auth_enabled %}import { createRouteGuard, type RouteOf } from '@baukit/navigation';

const LINKABLE_ROUTES = ['/'] as const;

/** A link inside this app. Every page is `/` with a query or a hash. */
export type AppRoute = RouteOf<(typeof LINKABLE_ROUTES)[number]>;

/** The only way to turn a notification's route or a sign-in return path into a link. */
export const parseAppRoute: (value: unknown) => AppRoute | null = createRouteGuard(LINKABLE_ROUTES);
{% else %}import type { RouteOf } from '@baukit/navigation';

/** A link inside this app. Every page is `/` with a query or a hash. */
export type AppRoute = RouteOf<'/'>;
{% endif %}