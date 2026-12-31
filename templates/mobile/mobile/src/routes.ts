import type { ExternalPathString, Href, RelativePathString } from 'expo-router';
{% if context.auth_enabled %}import {
  createHeldRouteGuard,
  createRouteGuard,
  type HeldPage,
  type RouteQuery,
  type RouteStorage,
} from '@baukit/navigation';
{% endif %}
/** A link to a screen in `app/`. `pnpm run routes` generates the list behind `Href`. */
export type AppRoute = Exclude<Extract<Href, string>, ExternalPathString | RelativePathString>;
{% if context.auth_enabled %}
const LINKABLE_ROUTES = [
  '/',
  '/workspace/items',
  '/workspace/privacy',
  '/profile',
  '/settings',
{% if context.backend %}  '/settings/activity',
  '/settings/permissions',
{% endif %}  '/delete-profile',
] as const satisfies readonly AppRoute[];

/**
 * The only way to turn a notification's route or a sign-in return path into a link.
 * Add a screen to `LINKABLE_ROUTES` before anything outside the app may open it.
 */
export const parseAppRoute: (value: unknown) => AppRoute | null = createRouteGuard(LINKABLE_ROUTES);

/**
 * Whether the app may store a route with a placeholder while it waits for the sign-in, such as
 * `{ '/items/[id]': 'stored', '/invite/[token]': 'memory' }`. Use `memory` when the path holds a
 * secret. After a restart, or the page load of a sign-in, the start screen then opens instead.
 * `'/invite/[token]': { memory: true, opensAt: '/invite' }` brings the page back after that page load.
 * Both screens then read the secret with `useHeldParams('/invite/[token]')`.
 */
const ROUTE_STORAGE: RouteStorage<(typeof LINKABLE_ROUTES)[number]> = {};

/** A route without its query and fragment, or `null` when the app must not store it. */
export const parseStoredRoute: (value: unknown) => AppRoute | null = createRouteGuard(
  LINKABLE_ROUTES,
  { storage: ROUTE_STORAGE },
);

/**
 * The query parameters that a page keeps across a sign-in in the web build, such as
 * `{ '/items/[id]': ['tab'] }`. All others are dropped. Name none that is a secret, because
 * `sessionStorage` holds them until the sign-in ends.
 */
const SIGN_IN_QUERY = {% if context.backend %}{
  '/settings/activity': ['from', 'to'],
}{% else %}{}{% endif %} as const satisfies RouteQuery<(typeof LINKABLE_ROUTES)[number]>;

/**
 * The query parameters that hold a one-time code, such as `{ '/join': ['code'] }`. The page opens
 * after the sign-in without them and reads them with `useHeldParams('/join')`. A name that is also in
 * `SIGN_IN_QUERY` does not compile.
 */
const SIGN_IN_SECRETS = {} as const satisfies RouteQuery<(typeof LINKABLE_ROUTES)[number]>;

/** The page with a one-time code that a link opens, or `null` for every other link. */
export const parseHeldPage: (value: unknown) => HeldPage | null = createHeldRouteGuard(
  LINKABLE_ROUTES,
  { storage: ROUTE_STORAGE, keepQuery: SIGN_IN_QUERY, secretQuery: SIGN_IN_SECRETS },
);
{% if context.pwa and not context.web %}
/** A route as the web build stores it for the time of a sign-in. */
export const parseSignInReturn: (value: unknown) => AppRoute | null = createRouteGuard(
  LINKABLE_ROUTES,
  { keepQuery: SIGN_IN_QUERY, storage: ROUTE_STORAGE },
);
{% endif %}{% endif %}