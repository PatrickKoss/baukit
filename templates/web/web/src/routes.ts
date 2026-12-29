{% if context.auth_enabled %}import {
  createHeldRouteGuard,
  createRouteGuard,
  type HeldPage,
  type RouteOf,
  type RouteQuery,
} from '@baukit/navigation';
{% else %}import type { RouteOf } from '@baukit/navigation';
{% endif %}
/** Every static page. Links outside this list do not compile, and `qa-smoke` opens each one. */
export const STATIC_ROUTES = ['/'{% if context.backend and context.auth_enabled %}, '/settings/activity', '/settings/permissions'{% endif %}] as const;

/** A link inside this app. {% if context.backend and context.auth_enabled %}Most pages are{% else %}Every page is{% endif %} `/` with a query or a hash. */
export type AppRoute = RouteOf<(typeof STATIC_ROUTES)[number]>;
{% if context.auth_enabled %}
/**
 * The query parameters that a page keeps across the sign-in. All others are dropped. Never name one
 * that holds a secret, because `sessionStorage` keeps it until the sign-in ends.
 */
const SIGN_IN_QUERY = {
  '/': ['page', 'item'],
{% if context.backend %}  '/settings/activity': ['from', 'to'],
{% endif %}} as const satisfies RouteQuery<(typeof STATIC_ROUTES)[number]>;

/**
 * The query parameters that hold a one-time code, such as `{ '/': ['invite'] }`. The backend keeps the
 * page during the sign-in. The page then opens without them and reads them with `useHeldParams('/')`.
 * A name that is also in `SIGN_IN_QUERY` does not compile.
 */
const SIGN_IN_SECRETS = {} as const satisfies RouteQuery<(typeof STATIC_ROUTES)[number]>;

/** The page to open after the sign-in, with only the parameters in `SIGN_IN_QUERY`. */
export const parseSignInReturn: (value: unknown) => AppRoute | null = createRouteGuard(
  STATIC_ROUTES,
  { keepQuery: SIGN_IN_QUERY },
);

/** The page with a one-time code that a link opens, or `null` for every other link. */
export const parseHeldPage: (value: unknown) => HeldPage | null = createHeldRouteGuard(
  STATIC_ROUTES,
  { storage: {}, keepQuery: SIGN_IN_QUERY, secretQuery: SIGN_IN_SECRETS },
);
{% endif %}