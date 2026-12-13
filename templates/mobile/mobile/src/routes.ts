import type { ExternalPathString, Href, RelativePathString } from 'expo-router';
{% if context.auth_enabled %}import { createRouteGuard } from '@baukit/navigation';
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
  '/delete-profile',
] as const satisfies readonly AppRoute[];

/**
 * The only way to turn a notification's route or a sign-in return path into a link.
 * Add a screen to `LINKABLE_ROUTES` before anything outside the app may open it.
 */
export const parseAppRoute: (value: unknown) => AppRoute | null = createRouteGuard(LINKABLE_ROUTES);
{% endif %}