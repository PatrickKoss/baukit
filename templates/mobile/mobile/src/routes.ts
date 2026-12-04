import type { ExternalPathString, Href, RelativePathString } from 'expo-router';
import { createRouteGuard } from '@baukit/navigation';

/** A link to a screen in `app/`. `pnpm run routes` generates the list behind `Href`. */
export type AppRoute = Exclude<Extract<Href, string>, ExternalPathString | RelativePathString>;

const LINKABLE_ROUTES = [
  '/',
  '/workspace/items',
  '/workspace/privacy',
{% if context.auth_enabled %}  '/profile',
  '/delete-profile',
{% endif %}] as const satisfies readonly AppRoute[];

/**
 * The only way to turn a notification's route or a sign-in return path into a link.
 * Add a screen to `LINKABLE_ROUTES` before anything outside the app may open it.
 */
export const parseAppRoute: (value: unknown) => AppRoute | null = createRouteGuard(LINKABLE_ROUTES);
