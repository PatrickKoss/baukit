import type { ExternalPathString, Href, RelativePathString } from 'expo-router';
{% if context.auth_enabled %}import { createRouteGuard, {% if context.pwa and not context.web %}type RouteQuery, {% endif %}type RouteStorage } from '@baukit/navigation';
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
 */
const ROUTE_STORAGE: RouteStorage<(typeof LINKABLE_ROUTES)[number]> = {};

/** A route without its query and fragment, or `null` when the app must not store it. */
export const parseStoredRoute: (value: unknown) => AppRoute | null = createRouteGuard(
  LINKABLE_ROUTES,
  { storage: ROUTE_STORAGE },
);
{% if context.pwa and not context.web %}
/**
 * The query parameters that a page keeps across a sign-in in the web build, such as
 * `{ '/items/[id]': ['tab'] }`. All others are dropped. Name none that is a secret, because
 * `sessionStorage` holds them until the sign-in ends.
 */
const SIGN_IN_QUERY: RouteQuery<(typeof LINKABLE_ROUTES)[number]> = {};

/** A route as the web build stores it for the time of a sign-in. */
export const parseSignInReturn: (value: unknown) => AppRoute | null = createRouteGuard(
  LINKABLE_ROUTES,
  { keepQuery: SIGN_IN_QUERY, storage: ROUTE_STORAGE },
);
{% endif %}{% endif %}