import { Platform } from 'react-native';
import { createCallQueue, ignoreFailure } from '@baukit/async';
import { isRecord, isSafeInteger, isString, parseJson } from '@baukit/type-guards';

import { authStorage } from './auth-storage';
import { PRODUCT_NAME } from './product';
import { parseStoredRoute, type AppRoute } from './routes';

/** How long a route waits for the end of a sign-in, also of one that registers an account first. */
const KEPT_ROUTE_LIFETIME_MS = 30 * 60 * 1000;
const STORAGE_KEY = `${PRODUCT_NAME}.route-after-sign-in.v1`;

interface KeptRoute {
  readonly route: string;
  readonly keptAt: number;
}

const inOrder = createCallQueue();
/** The stored route, `null` when nothing is stored, and `undefined` while this process does not know. */
let known: AppRoute | null | undefined;

function isKeptRoute(value: unknown): value is KeptRoute {
  return isRecord(value) && isString(value['route']) && isSafeInteger(value['keptAt']);
}

function access<T>(request: () => Promise<T>): Promise<T | undefined> {
  return ignoreFailure(inOrder(request), 'without the kept route the start screen opens');
}

/** Deletes the route on the device, also one of an earlier process. */
export function forgetRoute(): void {
  if (Platform.OS === 'web' || known === null) return;
  known = null;
  void access(() => authStorage.delete(STORAGE_KEY));
}

/**
 * Keeps the one route that waits for the sign-in on the device, because Android can end the app while
 * the browser is open. It stores no query, which can hold a one-time code, and no route that
 * `routes.ts` keeps in memory. Such a route replaces the stored one all the same. The same route keeps
 * its age. `null` says that no route waits any more, and leaves one of an earlier process that nobody
 * has read yet.
 */
export function keepRoute(waiting: AppRoute | null): void {
  if (Platform.OS === 'web') return;
  const route = parseStoredRoute(waiting);
  if (route === null) {
    if (waiting !== null || known !== undefined) forgetRoute();
    return;
  }
  if (route === known) return;
  known = route;
  const kept: KeptRoute = { route, keptAt: Date.now() };
  void access(() => authStorage.set(STORAGE_KEY, JSON.stringify(kept)));
}

function routeInTime(kept: KeptRoute | undefined): AppRoute | null {
  if (kept === undefined) return null;
  const age = Date.now() - kept.keptAt;
  return age >= 0 && age <= KEPT_ROUTE_LIFETIME_MS ? parseStoredRoute(kept.route) : null;
}

/** The route that waits for the sign-in, also from an earlier process, unless it is too old. */
export async function readKeptRoute(): Promise<AppRoute | null> {
  const before = known;
  if (before === null) return null;
  const stored = await access(() => authStorage.get(STORAGE_KEY));
  if (stored === undefined || known !== before) return null;
  const route = routeInTime(parseJson(stored, isKeptRoute));
  if (route === null) forgetRoute();
  else known = route;
  return route;
}
